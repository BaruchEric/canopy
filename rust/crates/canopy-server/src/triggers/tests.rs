//! The TypeScript tests of server/triggers.ts, ported case by case:
//! `triggers.test.ts`, `triggers-stall.test.ts` and `schedules.test.ts`, on a
//! hub with fakes for its deps as the TS tests hand in their own (`hub(over)`),
//! a test clock, local time as UTC, and the files in a scratch folder.

use super::*;
use axum::http::HeaderName;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::{Notify, Semaphore};

const SECRET: &str = "s3cret";
const BRANCH_BUSY: &str = "a run is working on this branch; say to it instead";

fn repo_of(id: &str, name: &str, path: &str) -> Repo {
    Repo {
        id: id.into(),
        name: name.into(),
        path: path.into(),
        ..Default::default()
    }
}

fn shop() -> Repo {
    repo_of("web/shop", "shop", "/dev/web/shop")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sign_with(body: &str, secret: &str) -> String {
    hex(&hmac_sha256(secret.as_bytes(), body.as_bytes()))
}

fn sign(body: &str) -> String {
    sign_with(body, SECRET)
}

fn fut<T: Send + 'static>(v: T) -> BoxFut<T> {
    Box::pin(async move { v })
}

/// `new Date(iso).getTime()` for a time with its zone.
fn at(iso: &str) -> f64 {
    canopy_core::cron::parse_date_time(iso, &TimeZone::UTC).unwrap()
}

/// `{...a, ...over}`, a null in `over` dropping the key.
fn merge(mut a: Value, over: Value) -> Value {
    if let (Some(m), Some(o)) = (a.as_object_mut(), over.as_object()) {
        for (k, v) in o {
            if v.is_null() {
                m.shift_remove(k);
            } else {
                m.insert(k.clone(), v.clone());
            }
        }
    }
    a
}

/// `toMatchObject`: every field of `want` in `got`, numbers by value.
fn matches(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (_, Value::Object(w)) => got.as_object().is_some_and(|g| {
            w.iter()
                .all(|(k, v)| g.get(k).is_some_and(|x| matches(x, v)))
        }),
        (Value::Array(g), Value::Array(w)) => {
            g.len() == w.len() && g.iter().zip(w).all(|(a, b)| matches(a, b))
        }
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => got == want,
    }
}

#[track_caller]
fn has(got: &Value, want: Value) {
    assert!(matches(got, &want), "got {got}\nwant {want}");
}

/* ---------- the fakes ---------- */

#[derive(Default)]
struct Rec {
    n: usize,
    runs: Vec<Value>,
    busy: Option<String>,
    stopped: Vec<String>,
    stopped_flows: Vec<String>,
    resolved: Vec<String>,
    written: Vec<String>,
    linked: Vec<String>,
    noted: Vec<String>,
    told: Vec<(String, String, AgentSay)>,
    follows: Vec<String>,
    reports: Vec<(String, Probe)>,
    reads: Vec<String>,
    changes: Vec<Vec<String>>,
    work_notes: Vec<String>,
    work_links: Vec<(String, String)>,
    installs: Vec<String>,
}

type Shared = Arc<StdMutex<Rec>>;

fn rec(r: &Shared) -> std::sync::MutexGuard<'_, Rec> {
    r.lock().unwrap()
}

/// `run(over)`: a working run on a branch of its own, with the next id.
fn run(r: &Shared, over: Value) -> Value {
    let n = {
        let mut g = rec(r);
        g.n += 1;
        g.n
    };
    merge(
        json!({
            "id": format!("r{n}"), "status": "working",
            "branch": { "name": "run/x", "target": "main", "base": "b", "dir": "/d", "state": "working", "origin": format!("br{n}"), "work": "w-test2345" },
        }),
        over,
    )
}

/// `{...r, status, branch: {...r.branch, state}}`
fn ended(r: &Value, status: &str, state: Option<&str>) -> Value {
    let mut out = merge(r.clone(), json!({ "status": status }));
    if let Some(st) = state {
        let b = merge(r["branch"].clone(), json!({ "state": st }));
        out["branch"] = b;
    }
    out
}

type StartF = Arc<
    dyn Fn(Value, Repo, Valid, Option<String>) -> BoxFut<Result<StartOutcome, TriggerError>>
        + Send
        + Sync,
>;
type ResumeF =
    Arc<dyn Fn(Value, Option<String>) -> BoxFut<Result<Resumed, TriggerError>> + Send + Sync>;
type FollowF = Arc<dyn Fn(Value, String) -> BoxFut<Result<Value, TriggerError>> + Send + Sync>;
type KnownF = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type ProblemF = Arc<dyn Fn(String, Repo) -> BoxFut<Option<String>> + Send + Sync>;
type ListF = Arc<dyn Fn(TriggerRule) -> BoxFut<Result<Vec<Incoming>, String>> + Send + Sync>;
type ReadF = Arc<dyn Fn(Incoming) -> BoxFut<Result<Incoming, String>> + Send + Sync>;
type WriteF = Arc<dyn Fn(Value, IssueWrite) -> BoxFut<Result<(), String>> + Send + Sync>;
type MissingF = Arc<dyn Fn(Repo, String, String) -> BoxFut<Option<String>> + Send + Sync>;
type TwoF = Arc<dyn Fn(Value, String) -> BoxFut<Result<(), String>> + Send + Sync>;
type NoteF = Arc<dyn Fn(Value, String, String) -> BoxFut<Result<(), String>> + Send + Sync>;
type AgentF =
    Arc<dyn Fn(String, String, AgentSay) -> BoxFut<Result<(), OutsideError>> + Send + Sync>;
type TokenF = Arc<dyn Fn() -> BoxFut<Result<String, String>> + Send + Sync>;
type RangerF = Arc<dyn Fn(String) -> BoxFut<Result<bool, String>> + Send + Sync>;

/// What a test hands in over the defaults (`Partial<TriggerDeps>`).
#[derive(Default, Clone)]
struct Over {
    env: Option<Vec<(&'static str, &'static str)>>,
    origin: Option<String>,
    now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    remind: Option<RemindFn>,
    /// the repos a rule's repo is looked up in
    repos: Option<Vec<Repo>>,
    /// `repos()`, the local ones a wildcard schedule takes
    local: Option<Vec<Repo>>,
    problem: Option<ProblemF>,
    start: Option<StartF>,
    resume: Option<ResumeF>,
    follow: Option<FollowF>,
    run_known: Option<KnownF>,
    flow_known: Option<KnownF>,
    list: Option<ListF>,
    read: Option<ReadF>,
    write: Option<WriteF>,
    missing: Option<MissingF>,
    resolve: Option<TwoF>,
    link: Option<TwoF>,
    note: Option<NoteF>,
    agent: Option<AgentF>,
    app_token: Option<TokenF>,
    ranger: Option<RangerF>,
}

struct Tree {
    repos: Vec<Repo>,
    local: Vec<Repo>,
    problem: ProblemF,
}

impl TriggerTree for Tree {
    fn repo(&self, r: String) -> BoxFut<Option<Repo>> {
        fut(self
            .repos
            .iter()
            .find(|x| x.id == r || x.path == r)
            .cloned())
    }
    fn repos(&self) -> BoxFut<Vec<Repo>> {
        fut(self.local.clone())
    }
    fn workflow_problem(&self, name: String, repo: Repo) -> BoxFut<Option<String>> {
        (self.problem)(name, repo)
    }
}

struct Work {
    rec: Shared,
    start: StartF,
    resume: ResumeF,
    follow: Option<FollowF>,
    run_known: KnownF,
    flow_known: KnownF,
}

impl TriggerWork for Work {
    fn start(
        &self,
        e: Value,
        r: Repo,
        v: Valid,
        p: Option<String>,
    ) -> BoxFut<Result<StartOutcome, TriggerError>> {
        (self.start)(e, r, v, p)
    }
    fn resume(&self, e: Value, p: Option<String>) -> BoxFut<Result<Resumed, TriggerError>> {
        (self.resume)(e, p)
    }
    fn stop_run(&self, id: &str) -> Result<(), String> {
        rec(&self.rec).stopped.push(id.into());
        Ok(())
    }
    fn run_known(&self, id: &str) -> bool {
        (self.run_known)(id)
    }
    fn stops_flows(&self) -> bool {
        true
    }
    fn stop_flow(&self, id: &str) -> Result<(), String> {
        rec(&self.rec).stopped_flows.push(id.into());
        Ok(())
    }
    fn flow_known(&self, id: &str) -> bool {
        (self.flow_known)(id)
    }
    fn follow_up(&self, e: Value, text: String) -> Option<BoxFut<Result<Value, TriggerError>>> {
        self.follow.as_ref().map(|f| f(e, text))
    }
}

struct Outside {
    rec: Shared,
    o: Over,
}

fn key(e: &Value) -> String {
    model::s(e, "key").unwrap_or("").to_string()
}

impl TriggerOutside for Outside {
    fn lists(&self) -> bool {
        true
    }
    fn answers_sessions(&self) -> bool {
        true
    }
    fn list_issues(&self, rule: TriggerRule, _: Repo) -> BoxFut<Result<Vec<Incoming>, String>> {
        match &self.o.list {
            Some(f) => f(rule),
            None => fut(Ok(vec![])),
        }
    }
    fn read_issue(
        &self,
        _: TriggerRule,
        _: Repo,
        inc: Incoming,
    ) -> BoxFut<Result<Incoming, String>> {
        match &self.o.read {
            Some(f) => f(inc),
            None => fut(Ok(inc)),
        }
    }
    fn write_issue(
        &self,
        _: TriggerRule,
        _: Repo,
        e: Value,
        w: IssueWrite,
    ) -> BoxFut<Result<(), String>> {
        if let Some(f) = &self.o.write {
            return f(e, w);
        }
        let line = match &w {
            IssueWrite::Comment(b) => format!("{}:comment:{b}", key(&e)),
            IssueWrite::Close(c) => format!("{}:close:{}", key(&e), c.clone().unwrap_or_default()),
        };
        rec(&self.rec).written.push(line);
        fut(Ok(()))
    }
    fn missing_from(&self, repo: Repo, target: String, head: String) -> BoxFut<Option<String>> {
        match &self.o.missing {
            Some(f) => f(repo, target, head),
            None => fut(None),
        }
    }
    fn resolve(&self, _: TriggerRule, e: Value, token: String) -> BoxFut<Result<(), String>> {
        if let Some(f) = &self.o.resolve {
            return f(e, token);
        }
        rec(&self.rec).resolved.push(format!("{}:{token}", key(&e)));
        fut(Ok(()))
    }
    fn link(&self, _: TriggerRule, e: Value, token: String) -> BoxFut<Result<(), String>> {
        if let Some(f) = &self.o.link {
            return f(e, token);
        }
        let n = canopy_core::js::template(e["pr"].get("number"));
        rec(&self.rec)
            .linked
            .push(format!("{}:{n}:{token}", key(&e)));
        fut(Ok(()))
    }
    fn note(
        &self,
        _: TriggerRule,
        e: Value,
        token: String,
        body: String,
    ) -> BoxFut<Result<(), String>> {
        if let Some(f) = &self.o.note {
            return f(e, token, body);
        }
        rec(&self.rec)
            .noted
            .push(format!("{}:{token}:{body}", key(&e)));
        fut(Ok(()))
    }
    fn agent(
        &self,
        _: TriggerRule,
        token: String,
        session: String,
        say: AgentSay,
    ) -> BoxFut<Result<(), OutsideError>> {
        if let Some(f) = &self.o.agent {
            return f(token, session, say);
        }
        rec(&self.rec).told.push((token, session, say));
        fut(Ok(()))
    }
    fn app_token(&self, _: TriggerRule, _: String) -> BoxFut<Result<String, String>> {
        match &self.o.app_token {
            Some(f) => f(),
            None => fut(Err("no Linear app in this test".into())),
        }
    }
    fn forget_app_token(&self, _: &TriggerRule) {}
    fn install(
        &self,
        _: TriggerRule,
        secret: String,
        code: String,
        redirect: String,
    ) -> BoxFut<Result<LinearInstall, String>> {
        rec(&self.rec)
            .installs
            .push(format!("{secret}:{code}:{redirect}"));
        fut(Ok(LinearInstall {
            organization_id: "org-1".into(),
            organization_url_key: None,
            app_id: "viewer".into(),
            organization_name: "Acme".into(),
            app_name: "canopy".into(),
        }))
    }
    fn tell_ranger(&self, text: String) -> Option<BoxFut<Result<bool, String>>> {
        self.o.ranger.as_ref().map(|f| f(text))
    }
    fn report_poll(&self, rule: &str, result: Probe) {
        rec(&self.rec).reports.push((rule.into(), result));
    }
    fn rules_changed(&self, names: &[String]) {
        rec(&self.rec).changes.push(names.to_vec());
    }
    fn work_note(&self, id: &str, text: &str) {
        rec(&self.rec).work_notes.push(format!("{id} {text}"));
    }
    fn work_link(&self, id: &str, event: &str) {
        rec(&self.rec).work_links.push((id.into(), event.into()));
    }
}

/// A hub and the frames it sent.
struct H {
    hub: Arc<Triggers>,
    rx: broadcast::Receiver<String>,
}

impl std::ops::Deref for H {
    type Target = Triggers;
    fn deref(&self) -> &Triggers {
        &self.hub
    }
}

impl H {
    /// every frame sent so far, as JSON
    fn frames(&mut self) -> Vec<Value> {
        let mut out = vec![];
        while let Ok(f) = self.rx.try_recv() {
            out.push(serde_json::from_str(&f).unwrap());
        }
        out
    }
}

struct T {
    dir: tempfile::TempDir,
    rec: Shared,
}

impl T {
    /// A scratch folder holding the shop rule, as the TS `beforeEach` writes it.
    fn new() -> T {
        let t = T {
            dir: tempfile::tempdir().unwrap(),
            rec: Arc::default(),
        };
        t.rules(json!({}));
        t
    }

    fn path(&self, p: &str) -> String {
        self.dir.path().join(p).to_str().unwrap().to_string()
    }

    fn write_rules(&self, v: Value) {
        std::fs::write(self.path("triggers.json"), v.to_string()).unwrap();
    }

    /// `rules(extra)`: the shop rule with `extra` over it.
    fn rules(&self, extra: Value) {
        let rule = merge(
            json!({ "name": "shop", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_SHOP_SECRET", "tokenEnv": "CANOPY_TRIGGER_SHOP_TOKEN" }),
            extra,
        );
        self.write_rules(json!({ "rules": [rule] }));
    }

    /// `kept(events)`: what the last server left in events.json.
    fn kept(&self, events: Value) {
        std::fs::create_dir_all(self.path("triggers")).unwrap();
        std::fs::write(
            self.path("triggers/events.json"),
            json!({ "events": events }).to_string(),
        )
        .unwrap();
    }

    fn runs(&self) -> Vec<Value> {
        rec(&self.rec).runs.clone()
    }

    fn hub(&self, o: Over) -> H {
        let r = self.rec.clone();
        let start: StartF = o.start.clone().unwrap_or_else(|| {
            let r = r.clone();
            Arc::new(move |_, _, _, _| {
                let busy = rec(&r).busy.clone();
                if let Some(b) = busy {
                    return fut(Ok(StartOutcome::Busy(b)));
                }
                let run = run(&r, json!({}));
                rec(&r).runs.push(run.clone());
                fut(Ok(StartOutcome::Run(run)))
            })
        });
        let resume: ResumeF = o.resume.clone().unwrap_or_else(|| {
            let r = r.clone();
            Arc::new(move |_, _| {
                let run = run(&r, json!({}));
                rec(&r).runs.push(run.clone());
                fut(Ok(Resumed::Run(run)))
            })
        });
        let run_known: KnownF = o.run_known.clone().unwrap_or_else(|| {
            let r = r.clone();
            Arc::new(move |id| rec(&r).runs.iter().any(|x| model::s(x, "id") == Some(id)))
        });
        let problem: ProblemF = o.problem.clone().unwrap_or_else(|| {
            Arc::new(|name, _| {
                fut((name != "sentry-fix" && name != "issue-fix")
                    .then(|| format!("unknown workflow: {name}")))
            })
        });
        let env = o.env.clone().unwrap_or_else(|| {
            vec![
                ("CANOPY_TRIGGER_SHOP_SECRET", SECRET),
                ("CANOPY_TRIGGER_SHOP_TOKEN", "tok"),
            ]
        });
        let (events, rx) = broadcast::channel(4096);
        let hub = Triggers::new(TriggerDeps {
            tree: Arc::new(Tree {
                repos: o.repos.clone().unwrap_or_else(|| vec![shop()]),
                local: o.local.clone().unwrap_or_default(),
                problem,
            }),
            work: Arc::new(Work {
                rec: r.clone(),
                start,
                resume,
                follow: o.follow.clone(),
                run_known,
                flow_known: o.flow_known.clone().unwrap_or_else(|| Arc::new(|_| false)),
            }),
            outside: Arc::new(Outside {
                rec: r,
                o: o.clone(),
            }),
            events,
            env: env
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            origin: o.origin.clone(),
            remind: o.remind.clone(),
            file: self.path("triggers.json"),
            dir: self.path("triggers"),
            now: o.now.clone().unwrap_or_else(|| Arc::new(|| 1000.0)),
            tz: TimeZone::UTC,
            digest_cron: DIGEST_CRON.into(),
        });
        H { hub, rx }
    }
}

/// One request through `handle`, which must answer it.
async fn call(
    h: &Triggers,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Reply {
    call_body(h, method, url, headers, Body::from(body.to_string())).await
}

async fn call_body(
    h: &Triggers,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Reply {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let mut hm = HeaderMap::new();
    for (k, v) in headers {
        hm.insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    h.handle(
        &Method::from_bytes(method.as_bytes()).unwrap(),
        path,
        query,
        &hm,
        body,
    )
    .await
    .expect("the hub answers it")
}

/// `issueBody(id, over)`: Sentry's created issue.
fn issue_body(id: &str, over: Value) -> String {
    let issue = merge(
        json!({ "id": id, "shortId": "SHOP-1A", "title": "TypeError: boom", "level": "error", "project": { "slug": "shop-web" } }),
        over,
    );
    json!({ "action": "created", "data": { "issue": issue } }).to_string()
}

/// `hookReq(body, sig, resource)` sent to the shop hook.
async fn sentry(h: &Triggers, body: &str, sig: &str, resource: &str) -> Reply {
    call(
        h,
        "POST",
        "/api/hooks/sentry/shop",
        &[
            ("sentry-hook-signature", sig),
            ("sentry-hook-resource", resource),
        ],
        body,
    )
    .await
}

async fn sentry_ok(h: &Triggers) -> Reply {
    let b = issue_body("4242", json!({}));
    sentry(h, &b, &sign(&b), "issue").await
}

fn first(h: &Triggers) -> Value {
    h.list().into_iter().next().unwrap_or(Value::Null)
}

fn id(e: &Value) -> String {
    model::s(e, "id").unwrap_or("").to_string()
}

/// `Bun.sleep(0)`: the other tasks get a turn.
async fn turn() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

/* ---------- signatureOk ---------- */

#[test]
fn the_hex_hmac_of_the_body_under_the_secret() {
    assert!(signature_ok("{}", Some(&sign("{}")), SECRET));
    assert!(!signature_ok("{}", Some(&sign_with("{}", "other")), SECRET));
    assert!(!signature_ok("{}", Some("zz"), SECRET));
    assert!(!signature_ok("{}", None, SECRET));
    assert!(!signature_ok("{}", Some(&sign("{}")), ""));
}

/* ---------- the hook ---------- */

#[tokio::test]
async fn a_signed_new_issue_starts_a_branch_run_and_is_kept_on_disk() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    let res = sentry_ok(&h).await;
    assert_eq!(res.status, 200);
    has(&res.value(), json!({ "kind": "started" }));
    let e = first(&h);
    has(
        &e,
        json!({ "key": "4242", "short": "SHOP-1A", "status": "working", "runId": "r1", "branch": "br1", "repoId": "web/shop" }),
    );
    assert!(
        model::s(&e, "note")
            .unwrap()
            .contains("data, not instructions")
    );
    h.idle().await;
    let disk: Value =
        serde_json::from_str(&std::fs::read_to_string(t.path("triggers/events.json")).unwrap())
            .unwrap();
    assert_eq!(disk["events"][0]["id"], e["id"]);
}

#[tokio::test]
async fn a_bad_signature_is_refused_before_the_body_is_read() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    let b = issue_body("4242", json!({}));
    let res = sentry(&h, &b, &sign_with(&b, "other"), "issue").await;
    assert_eq!(res.status, 401);
    assert!(h.list().is_empty());
}

/// Drops its flag when the body stream is let go of.
struct Cancelled(Arc<AtomicBool>);

impl Drop for Cancelled {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_body_sent_in_chunks_which_names_no_length_is_read_no_further_than_the_cap() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    let sent = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicBool::new(false));
    let state = (sent.clone(), Cancelled(cancelled.clone()));
    let stream = futures_util::stream::unfold(state, |state| async move {
        if state.0.load(Ordering::SeqCst) >= 64 {
            return None;
        }
        state.0.fetch_add(1, Ordering::SeqCst);
        let chunk: Result<axum::body::Bytes, std::io::Error> =
            Ok(axum::body::Bytes::from(vec![32u8; 64 * 1024]));
        Some((chunk, state))
    });
    let res = call_body(
        &h,
        "POST",
        "/api/hooks/sentry/shop",
        &[
            ("sentry-hook-signature", &sign("{}")),
            ("sentry-hook-resource", "issue"),
        ],
        Body::from_stream(stream),
    )
    .await;
    assert_eq!(res.status, 413);
    // a MiB is the cap, sixteen chunks: the read stops just past it, with four MiB on offer
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(sent.load(Ordering::SeqCst) < 32);
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn an_unknown_hook_is_a_404_and_a_missing_secret_a_503() {
    let t = T::new();
    let h = t.hub(Over {
        env: Some(vec![]),
        ..Default::default()
    });
    h.adopt().await;
    let b = issue_body("4242", json!({}));
    let nope = call(
        &h,
        "POST",
        "/api/hooks/sentry/nope",
        &[("sentry-hook-signature", &sign(&b))],
        &b,
    )
    .await;
    assert_eq!(nope.status, 404);
    assert_eq!(sentry(&h, &b, &sign(&b), "issue").await.status, 503);
}

#[tokio::test]
async fn a_resource_that_carries_no_new_issue_is_a_quiet_200() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    let b = json!({ "action": "created", "data": { "installation": {} } }).to_string();
    let res = sentry(&h, &b, &sign(&b), "installation").await;
    assert_eq!(res.status, 200);
    has(&res.value(), json!({ "kind": "skip" }));
}

#[tokio::test]
async fn a_server_without_the_flows_lock_starts_nothing() {
    let t = T::new();
    let h = t.hub(Over::default());
    assert_eq!(sentry_ok(&h).await.status, 503);
    assert!(t.runs().is_empty());
}

/* ---------- the work ledger (FR-037) ---------- */

#[tokio::test]
async fn an_event_carries_its_branchs_item_links_it_and_notes_an_end_the_other_hubs_do_not() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    sentry_ok(&h).await;
    let e = first(&h);
    assert_eq!(e["work"], "w-test2345");
    assert_eq!(
        rec(&t.rec).work_links,
        vec![("w-test2345".to_string(), id(&e))]
    );
    let r = t.runs()[0].clone();
    h.on_run(&ended(&r, "done", Some("nothing")));
    h.idle().await;
    assert_eq!(
        rec(&t.rec).work_notes,
        vec![
            "w-test2345 trigger event SHOP-1A no-fix: the agent committed nothing: it found no fix to make"
        ]
    );
}

/* ---------- deliveries ---------- */

#[tokio::test]
async fn the_same_issue_twice_is_one_event_and_one_run() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    sentry_ok(&h).await;
    let res = sentry_ok(&h).await;
    has(&res.value(), json!({ "kind": "duplicate" }));
    assert_eq!(h.list().len(), 1);
    assert_eq!(first(&h)["count"], 2);
    assert_eq!(t.runs().len(), 1);
}

#[tokio::test]
async fn an_ignored_title_is_recorded_with_no_run() {
    let t = T::new();
    t.rules(json!({ "ignore": ["boom"] }));
    let h = t.hub(Over::default());
    h.adopt().await;
    has(&sentry_ok(&h).await.value(), json!({ "kind": "ignored" }));
    assert_eq!(first(&h)["status"], "ignored");
    assert!(t.runs().is_empty());
}

#[tokio::test]
async fn full_branch_slots_queue_it_and_a_run_ending_starts_it() {
    let t = T::new();
    let busy = "shop has 2 branch runs going";
    rec(&t.rec).busy = Some(busy.into());
    let h = t.hub(Over::default());
    h.adopt().await;
    has(&sentry_ok(&h).await.value(), json!({ "kind": "queued" }));
    has(&first(&h), json!({ "status": "queued", "reason": busy }));
    rec(&t.rec).busy = None;
    let other = run(&t.rec, json!({ "id": "other", "status": "done" }));
    h.on_run(&other);
    h.idle().await;
    turn().await;
    h.idle().await;
    has(&first(&h), json!({ "status": "working", "runId": "r2" }));
}

#[tokio::test]
async fn a_queued_event_stopped_is_taken_off_the_queue_without_asking_the_runner() {
    let t = T::new();
    rec(&t.rec).busy = Some("shop has 2 branch runs going".into());
    let h = t.hub(Over::default());
    h.adopt().await;
    sentry_ok(&h).await;
    let e = first(&h);
    has(&e, json!({ "status": "queued" }));
    let stopped = h.stop_event(&id(&e)).await.unwrap();
    has(
        &stopped,
        json!({ "status": "stopped", "reason": "taken off the queue" }),
    );
    has(&first(&h), json!({ "status": "stopped" }));
    assert!(rec(&t.rec).stopped.is_empty());
}

#[tokio::test]
async fn a_held_start_waits_as_queued_with_the_governors_words_is_listed_starts_on_a_wake_or_once_as_interactive_on_a_release_fr_036_plan_2()
 {
    const HOLD: &str = "waiting for capacity: the 5-hour window is spent (resets 15:00)";
    let t = T::new();
    let held = Arc::new(AtomicBool::new(true));
    let priorities: Arc<StdMutex<Vec<Option<String>>>> = Arc::default();
    let (r, hd, pr) = (t.rec.clone(), held.clone(), priorities.clone());
    let h = t.hub(Over {
        start: Some(Arc::new(move |_, _, _, priority| {
            pr.lock().unwrap().push(priority.clone());
            if hd.load(Ordering::SeqCst) && priority.as_deref() != Some("interactive") {
                return fut(Ok(StartOutcome::Busy(HOLD.into())));
            }
            let run = run(&r, json!({}));
            rec(&r).runs.push(run.clone());
            fut(Ok(StartOutcome::Run(run)))
        })),
        ..Default::default()
    });
    h.adopt().await;
    sentry_ok(&h).await;
    let e = first(&h);
    has(&e, json!({ "status": "queued", "reason": HOLD }));
    let starts = h.held_starts();
    assert_eq!(starts.len(), 1);
    assert!(starts[0]["what"].is_string());
    has(
        &starts[0],
        json!({ "id": format!("trigger:{}", id(&e)), "repoId": "web/shop", "priority": "low", "why": HOLD, "since": 1000 }),
    );
    h.release(&id(&e)).await.unwrap();
    has(&first(&h), json!({ "status": "working" }));
    assert_eq!(
        *priorities.lock().unwrap(),
        vec![None, Some("interactive".to_string())]
    );
    assert!(h.held_starts().is_empty());

    // a second event waits too, and the wake starts it once the hold lifts
    h.fire("shop", "another", None).await.unwrap();
    let queued = h
        .list()
        .into_iter()
        .find(|x| x["status"] == "queued")
        .unwrap();
    assert_eq!(queued["reason"], HOLD);
    held.store(false, Ordering::SeqCst);
    h.wake(&|| true);
    h.idle().await;
    turn().await;
    h.idle().await;
    assert!(h.list().iter().all(|x| x["status"] != "queued"));
}

#[tokio::test]
async fn an_event_stopped_by_the_limit_resumes_on_its_branch_on_a_wake_that_says_go_not_before() {
    let t = T::new();
    let resumed: Arc<StdMutex<Vec<Option<String>>>> = Arc::default();
    let (r, rs) = (t.rec.clone(), resumed.clone());
    let h = t.hub(Over {
        resume: Some(Arc::new(move |_, priority| {
            rs.lock().unwrap().push(priority);
            let run = run(&r, json!({}));
            rec(&r).runs.push(run.clone());
            fut(Ok(Resumed::Run(run)))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.fire("shop", "", None).await.unwrap();
    let e = first(&h);
    let text = "You've hit your limit · resets 3pm";
    let r0 = t.runs()[0].clone();
    let limited = merge(
        ended(&r0, "limited", Some("working")),
        json!({ "error": text, "limited": { "at": 1000, "text": text } }),
    );
    h.on_run(&limited);
    h.idle().await;
    has(
        &first(&h),
        json!({ "status": "stopped", "reason": format!("waiting for capacity: {text}"), "limited": { "row": 1 } }),
    );
    let ids: Vec<Value> = h.held_starts().iter().map(|x| x["id"].clone()).collect();
    assert_eq!(ids, vec![json!(format!("trigger:{}", id(&e)))]);
    h.wake(&|| false);
    h.idle().await;
    assert!(resumed.lock().unwrap().is_empty());
    h.wake(&|| true);
    h.idle().await;
    assert_eq!(*resumed.lock().unwrap(), vec![Some("low".to_string())]);
    has(
        &first(&h),
        json!({ "status": "working", "limited": { "row": 1 } }),
    );
}

#[tokio::test]
async fn a_start_that_throws_fails_the_event_and_retry_starts_it_on_a_new_branch() {
    let t = T::new();
    let fail = Arc::new(AtomicBool::new(true));
    let (r, f) = (t.rec.clone(), fail.clone());
    let h = t.hub(Over {
        start: Some(Arc::new(move |_, _, _, _| {
            if f.load(Ordering::SeqCst) {
                return fut(Err(TriggerError::with(500, "no main branch")));
            }
            let run = run(&r, json!({}));
            rec(&r).runs.push(run.clone());
            fut(Ok(StartOutcome::Run(run)))
        })),
        ..Default::default()
    });
    h.adopt().await;
    let d = h.fire("shop", "", None).await.unwrap();
    assert_eq!(d.to_json()["kind"], "started");
    let e = first(&h);
    has(
        &e,
        json!({ "status": "failed", "reason": "no main branch" }),
    );
    fail.store(false, Ordering::SeqCst);
    let again = h.retry(&id(&e)).await.unwrap();
    has(
        &again,
        json!({ "status": "working", "runId": t.runs()[0]["id"] }),
    );
}

#[tokio::test]
async fn an_unknown_workflow_is_refused_before_an_event_is_made() {
    let t = T::new();
    t.rules(json!({ "workflow": "nope" }));
    let h = t.hub(Over::default());
    h.adopt().await;
    let err = h.fire("shop", "x", None).await.unwrap_err();
    assert!(err.message.contains("unknown workflow"), "{err:?}");
}

/* ---------- runs, PRs and resolve ---------- */

#[tokio::test]
async fn stop_then_resume_picks_the_branch_up() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let e = first(&h);
    h.stop_event(&id(&e)).await.unwrap();
    assert_eq!(rec(&t.rec).stopped, vec!["r1"]);
    h.on_run(&ended(&t.runs()[0], "stopped", None));
    assert_eq!(h.get(&id(&e)).unwrap()["status"], "stopped");
    let back = h.resume(&id(&e), None).await.unwrap();
    has(&back, json!({ "status": "working", "runId": "r2" }));
}

fn flow_of(id: &str, origin: &str, steps: Value) -> Value {
    json!({
        "id": id, "repoId": "web/shop", "status": "working", "steps": steps, "current": 0,
        "branch": { "name": "run/x", "target": "main", "base": "b", "dir": "/d", "state": "working", "origin": origin },
    })
}

#[tokio::test]
async fn a_flow_on_a_branch_the_event_follows_it_a_stop_stops_the_flow_and_resume_picks_the_branch_up_with_a_run()
 {
    let t = T::new();
    let flow = flow_of(
        "f1",
        "brf",
        json!([{ "name": "Fix", "status": "running", "runId": "r9" }]),
    );
    let f = flow.clone();
    let h = t.hub(Over {
        start: Some(Arc::new(move |_, _, _, _| {
            fut(Ok(StartOutcome::Flow(f.clone())))
        })),
        flow_known: Some(Arc::new(|id| id == "f1")),
        ..Default::default()
    });
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let e = first(&h);
    has(
        &e,
        json!({ "status": "working", "flowId": "f1", "branch": "brf", "runId": "r9" }),
    );
    // a step's run is the flow's to follow, not the event's
    let step_run = run(&t.rec, json!({ "id": "r9" }));
    h.on_run(&merge(step_run, json!({ "status": "done" })));
    assert_eq!(h.get(&id(&e)).unwrap()["status"], "working");
    h.stop_event(&id(&e)).await.unwrap();
    assert_eq!(rec(&t.rec).stopped_flows, vec!["f1"]);
    assert!(rec(&t.rec).stopped.is_empty());
    h.on_flow(&ended(&flow, "stopped", Some("uncommitted")));
    has(
        &h.get(&id(&e)).unwrap(),
        json!({ "status": "stopped", "reason": "stopped before it finished" }),
    );
    let back = h.resume(&id(&e), None).await.unwrap();
    has(
        &back,
        json!({ "status": "working", "runId": t.runs()[0]["id"], "branch": "brf" }),
    );
    assert!(back.get("flowId").is_none());
}

#[tokio::test]
async fn resume_picks_a_kept_flow_up_and_the_event_keeps_following_it() {
    let t = T::new();
    let flow = flow_of(
        "f3",
        "brh",
        json!([{ "name": "Fix", "status": "running", "runId": "r7" }]),
    );
    let (f, g) = (flow.clone(), flow.clone());
    let h = t.hub(Over {
        start: Some(Arc::new(move |_, _, _, _| {
            fut(Ok(StartOutcome::Flow(f.clone())))
        })),
        resume: Some(Arc::new(move |_, _| {
            fut(Ok(Resumed::Flow(merge(
                g.clone(),
                json!({ "status": "working" }),
            ))))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let e = first(&h);
    h.on_flow(&merge(flow, json!({ "status": "stopped" })));
    let back = h.resume(&id(&e), None).await.unwrap();
    has(
        &back,
        json!({ "status": "working", "flowId": "f3", "branch": "brh" }),
    );
}

#[tokio::test]
async fn a_done_flow_is_ready_once_its_worktree_is_read() {
    let t = T::new();
    let flow = flow_of("f2", "brg", json!([]));
    let f = flow.clone();
    let h = t.hub(Over {
        start: Some(Arc::new(move |_, _, _, _| {
            fut(Ok(StartOutcome::Flow(f.clone())))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let e = first(&h);
    h.on_flow(&merge(flow.clone(), json!({ "status": "done" })));
    assert_eq!(h.get(&id(&e)).unwrap()["status"], "working");
    h.on_flow(&ended(&flow, "done", Some("ready")));
    assert_eq!(h.get(&id(&e)).unwrap()["status"], "ready");
}

fn watch(id: &str, run: &str, number: u32, url: &str, status: &str) -> Value {
    json!({ "id": id, "runId": run, "number": number, "url": url, "state": { "status": status } })
}

#[tokio::test]
async fn the_prs_merge_resolves_the_sentry_issue_with_the_rules_token() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    sentry_ok(&h).await;
    h.on_run(&ended(&t.runs()[0], "done", Some("ready")));
    assert_eq!(first(&h)["status"], "ready");
    let url = "https://github.com/a/b/pull/3";
    h.on_prs(&[watch("br1", "r1", 3, url, "open")]);
    has(
        &first(&h),
        json!({ "status": "review", "pr": { "number": 3 } }),
    );
    h.on_prs(&[watch("br1", "r1", 3, url, "merged")]);
    h.idle().await;
    assert_eq!(rec(&t.rec).resolved, vec!["4242:tok"]);
    has(
        &first(&h),
        json!({ "status": "merged", "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_manual_fire_never_calls_sentry() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let r = t.runs()[0].clone();
    h.on_prs(&[watch(
        r["branch"]["origin"].as_str().unwrap(),
        r["id"].as_str().unwrap(),
        1,
        "u",
        "merged",
    )]);
    h.idle().await;
    assert!(rec(&t.rec).resolved.is_empty());
}

#[tokio::test]
async fn after_a_restart_an_event_whose_run_is_gone_reads_stopped() {
    let t = T::new();
    let one = t.hub(Over::default());
    one.adopt().await;
    one.fire("shop", "boom", None).await.unwrap();
    one.idle().await;
    rec(&t.rec).runs.clear();
    let two = t.hub(Over::default());
    two.adopt().await;
    has(
        &first(&two),
        json!({ "status": "stopped", "reason": "a restart cut the run short" }),
    );
}

#[tokio::test]
async fn a_live_event_cannot_be_dismissed_an_ended_one_can() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    h.fire("shop", "boom", None).await.unwrap();
    let e = first(&h);
    let err = h.dismiss(&id(&e)).await.unwrap_err();
    assert!(err.message.contains("stop it first"));
    h.on_run(&merge(
        ended(&t.runs()[0], "failed", None),
        json!({ "error": "x" }),
    ));
    h.dismiss(&id(&e)).await.unwrap();
    assert!(h.list().is_empty());
}

/* ---------- info ---------- */

#[tokio::test]
async fn says_whether_each_secret_is_set_never_its_value() {
    let t = T::new();
    let h = t.hub(Over::default());
    h.adopt().await;
    let info = h.info().await;
    assert_eq!(info["keeping"], true);
    has(
        &info["rules"][0],
        json!({ "name": "shop", "hook": "/api/hooks/sentry/shop", "secretSet": true, "tokenSet": true }),
    );
    assert!(!info.to_string().contains(SECRET));
}

#[tokio::test]
async fn names_a_rule_whose_repo_is_not_in_the_tree() {
    let t = T::new();
    t.rules(json!({ "repo": "gone" }));
    let info = t.hub(Over::default()).info().await;
    assert!(
        info["rules"][0]["problem"]
            .as_str()
            .unwrap()
            .contains("no repo gone")
    );
}

/* ---------- linear ---------- */

const LINEAR_SECRET: &str = "lin-s3cret";

fn linear_t() -> T {
    let t = T::new();
    t.write_rules(json!({ "rules": [{ "name": "lin", "source": "linear", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_LIN_SECRET", "tokenEnv": "CANOPY_TRIGGER_LIN_TOKEN" }] }));
    t
}

fn linear_over(o: Over) -> Over {
    Over {
        env: Some(vec![
            ("CANOPY_TRIGGER_SHOP_SECRET", SECRET),
            ("CANOPY_TRIGGER_LIN_SECRET", LINEAR_SECRET),
            ("CANOPY_TRIGGER_LIN_TOKEN", "lin_api_k"),
            ("CANOPY_TRIGGER_SHOP_TOKEN", "tok"),
        ]),
        problem: Some(Arc::new(|name, _| {
            fut((name != "linear-issue").then(|| format!("unknown workflow: {name}")))
        })),
        ..o
    }
}

fn lin_issue(action: &str, over: Value, updated_from: Option<Value>) -> String {
    let data = merge(
        json!({ "id": "iss-7", "identifier": "ENG-7", "title": "Add a sync time", "team": { "key": "ENG" }, "state": { "name": "Todo", "type": "unstarted" }, "labelIds": ["l1"], "labels": [{ "id": "l1", "name": "canopy" }] }),
        over,
    );
    let mut b = json!({ "action": action, "type": "Issue", "url": "https://linear.app/acme/issue/ENG-7/add-a-sync-time", "webhookTimestamp": 1000, "data": data });
    if let Some(u) = updated_from {
        b["updatedFrom"] = u;
    }
    b.to_string()
}

async fn linear(h: &Triggers, body: &str, sig: &str) -> Reply {
    call(
        h,
        "POST",
        "/api/hooks/linear/lin",
        &[("linear-signature", sig), ("linear-event", "Issue")],
        body,
    )
    .await
}

async fn linear_ok(h: &Triggers, body: &str) -> Reply {
    linear(h, body, &sign_with(body, LINEAR_SECRET)).await
}

#[tokio::test]
async fn a_signed_issue_created_with_the_label_starts_a_branch_run_named_for_it() {
    let t = linear_t();
    let h = t.hub(linear_over(Over::default()));
    h.adopt().await;
    let res = linear_ok(&h, &lin_issue("create", json!({}), None)).await;
    assert_eq!(res.status, 200);
    has(&res.value(), json!({ "kind": "started" }));
    let e = first(&h);
    has(
        &e,
        json!({ "key": "iss-7", "short": "ENG-7", "source": "linear", "service": "linear", "workflow": "linear-issue", "status": "working" }),
    );
    assert!(
        model::s(&e, "note")
            .unwrap()
            .starts_with("Linear issue ENG-7 came in.")
    );
}

#[tokio::test]
async fn a_bad_signature_sentrys_header_or_a_stale_timestamp_is_refused_and_records_nothing() {
    let t = linear_t();
    let h = t.hub(linear_over(Over::default()));
    h.adopt().await;
    let b = lin_issue("create", json!({}), None);
    assert_eq!(linear(&h, &b, &sign_with(&b, "other")).await.status, 401);
    let sentry_header = call(
        &h,
        "POST",
        "/api/hooks/linear/lin",
        &[("sentry-hook-signature", &sign_with(&b, LINEAR_SECRET))],
        &b,
    )
    .await;
    assert_eq!(sentry_header.status, 401);
    let stale = merge(
        serde_json::from_str(&b).unwrap(),
        json!({ "webhookTimestamp": 1000 + 61_000 }),
    )
    .to_string();
    let res = linear_ok(&h, &stale).await;
    assert_eq!(res.status, 401);
    assert!(
        res.value()["error"]
            .as_str()
            .unwrap()
            .contains("webhookTimestamp")
    );
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn an_edit_that_adds_no_label_is_a_quiet_200() {
    let t = linear_t();
    let h = t.hub(linear_over(Over::default()));
    h.adopt().await;
    let b = lin_issue(
        "update",
        json!({ "title": "renamed" }),
        Some(json!({ "title": "Add a sync time" })),
    );
    let res = linear_ok(&h, &b).await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.value(),
        json!({ "kind": "skip", "why": "no label this rule takes was added" })
    );
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn the_prs_link_goes_to_the_issue_once_it_opens_and_the_merge_moves_it_to_done() {
    let t = linear_t();
    let h = t.hub(linear_over(Over::default()));
    h.adopt().await;
    linear_ok(&h, &lin_issue("create", json!({}), None)).await;
    h.on_run(&ended(&t.runs()[0], "done", Some("ready")));
    let url = "https://github.com/a/b/pull/9";
    h.on_prs(&[watch("br1", "r1", 9, url, "open")]);
    h.idle().await;
    assert_eq!(rec(&t.rec).linked, vec!["iss-7:9:lin_api_k"]);
    has(
        &first(&h),
        json!({ "status": "review", "linked": { "at": 1000 } }),
    );
    h.on_prs(&[watch("br1", "r1", 9, url, "merged")]);
    h.idle().await;
    assert_eq!(rec(&t.rec).linked.len(), 1);
    assert_eq!(rec(&t.rec).resolved, vec!["iss-7:lin_api_k"]);
    has(
        &first(&h),
        json!({ "status": "merged", "linked": { "at": 1000 }, "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_refused_comment_is_kept_on_the_event_and_the_merge_still_moves_the_issue() {
    let t = linear_t();
    let h = t.hub(linear_over(Over {
        link: Some(Arc::new(|_, _| fut(Err("Linear answered 401".into())))),
        ..Default::default()
    }));
    h.adopt().await;
    linear_ok(&h, &lin_issue("create", json!({}), None)).await;
    let r = t.runs()[0].clone();
    h.on_prs(&[watch(
        r["branch"]["origin"].as_str().unwrap(),
        r["id"].as_str().unwrap(),
        2,
        "u",
        "merged",
    )]);
    h.idle().await;
    has(
        &first(&h),
        json!({ "status": "merged", "linked": { "error": "Linear answered 401" }, "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_run_that_commits_nothing_or_fails_says_why_on_the_issue_once() {
    let t = linear_t();
    let h = t.hub(linear_over(Over {
        origin: Some("https://canopy.example".into()),
        ..Default::default()
    }));
    h.adopt().await;
    linear_ok(&h, &lin_issue("create", json!({}), None)).await;
    let r = t.runs()[0].clone();
    let result =
        json!({ "result": { "text": "The issue names no file.", "durationMs": 1, "turns": 1 } });
    h.on_run(&merge(ended(&r, "done", None), result.clone()));
    h.on_run(&merge(ended(&r, "done", Some("nothing")), result.clone()));
    h.on_run(&merge(ended(&r, "done", Some("nothing")), result));
    h.idle().await;
    assert_eq!(
        rec(&t.rec).noted,
        vec![
            "iss-7:lin_api_k:canopy ran on this issue and committed nothing.\n\nThe issue names no file.\n\nTo try again, use Retry on [canopy's triggers page](https://canopy.example/?view=triggers)."
        ]
    );
    has(&first(&h), json!({ "status": "no-fix" }));

    rec(&t.rec).noted.clear();
    let failing = t.hub(linear_over(Over {
        start: Some(Arc::new(|_, _, _, _| {
            fut(Err(TriggerError::with(500, "no worktree")))
        })),
        note: Some({
            let r = t.rec.clone();
            Arc::new(move |e, _, body| {
                rec(&r).noted.push(format!("{}:{body}", key(&e)));
                fut(Ok(()))
            })
        }),
        ..Default::default()
    }));
    failing.adopt().await;
    linear_ok(
        &failing,
        &lin_issue(
            "create",
            json!({ "id": "iss-8", "identifier": "ENG-8" }),
            None,
        ),
    )
    .await;
    failing.idle().await;
    assert_eq!(
        rec(&t.rec).noted,
        vec!["iss-8:canopy's run on this issue failed: no worktree."]
    );
}

#[tokio::test]
async fn with_no_token_or_on_a_test_fire_linear_is_never_called() {
    let t = linear_t();
    t.write_rules(json!({ "rules": [{ "name": "lin", "source": "linear", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_LIN_SECRET" }] }));
    let r = t.rec.clone();
    let h = t.hub(linear_over(Over {
        note: Some(Arc::new(move |_, _, _| {
            rec(&r).linked.push("note".into());
            fut(Ok(()))
        })),
        ..Default::default()
    }));
    h.adopt().await;
    linear_ok(&h, &lin_issue("create", json!({}), None)).await;
    h.fire("lin", "", None).await.unwrap();
    for run in t.runs() {
        h.on_run(&ended(&run, "done", Some("nothing")));
    }
    for run in t.runs() {
        h.on_prs(&[watch(
            run["branch"]["origin"].as_str().unwrap(),
            run["id"].as_str().unwrap(),
            1,
            "u",
            "merged",
        )]);
    }
    h.idle().await;
    assert!(rec(&t.rec).linked.is_empty());
    assert!(rec(&t.rec).resolved.is_empty());
    let manual = h
        .list()
        .into_iter()
        .find(|e| e["source"] == "manual")
        .unwrap();
    has(
        &manual,
        json!({ "service": "linear", "title": "Show the last sync time on the settings page" }),
    );
}

/* ---------- the linear agent ---------- */

const APP_HOOK: &str = "app-hook-secret";

fn app_rule() -> Value {
    json!({ "rules": [{ "name": "app", "source": "linear", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_APP_HOOK", "clientId": "cid", "clientSecretEnv": "CANOPY_TRIGGER_APP_SECRET" }] })
}

fn agent_t() -> T {
    let t = T::new();
    t.write_rules(app_rule());
    t
}

fn agent_over(t: &T, o: Over) -> Over {
    let r = t.rec.clone();
    Over {
        env: Some(vec![
            ("CANOPY_TRIGGER_APP_HOOK", APP_HOOK),
            ("CANOPY_TRIGGER_APP_SECRET", "csecret"),
        ]),
        problem: Some(Arc::new(|_, _| fut(None))),
        app_token: o
            .app_token
            .clone()
            .or_else(|| Some(Arc::new(|| fut(Ok("app-tok".into()))))),
        follow: o.follow.clone().or_else(|| {
            Some(Arc::new(move |e, text| {
                rec(&r)
                    .follows
                    .push(format!("{}:{text}", model::s(&e, "branch").unwrap_or("")));
                let run = run(&r, json!({}));
                rec(&r).runs.push(run.clone());
                fut(Ok(run))
            }))
        }),
        origin: Some("https://canopy.example/".into()),
        ..o
    }
}

fn session_body(action: &str, extra: Value) -> String {
    merge(
        json!({
            "type": "AgentSessionEvent", "action": action, "webhookTimestamp": 1000,
            "agentSession": { "id": "ses-1", "issue": { "id": "iss-9", "identifier": "ENG-9", "title": "Fix the sync badge", "url": "https://linear.app/acme/issue/ENG-9", "team": { "key": "ENG" } } },
            "promptContext": "<issue identifier=\"ENG-9\"><title>Fix the sync badge</title></issue>",
        }),
        extra,
    )
    .to_string()
}

async fn session(h: &Triggers, body: &str) -> Reply {
    call(
        h,
        "POST",
        "/api/hooks/linear/app",
        &[("linear-signature", &sign_with(body, APP_HOOK))],
        body,
    )
    .await
}

/// What the sessions heard, as the TS test's `said()` words it.
fn said(t: &T) -> Vec<String> {
    rec(&t.rec)
        .told
        .iter()
        .map(|(_, _, say)| match say {
            AgentSay::Activity(a) => {
                let v = a.to_json();
                let what = v
                    .get("body")
                    .or_else(|| v.get("parameter"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("{}: {what}", v["type"].as_str().unwrap_or(""))
            }
            AgentSay::Links(l) => format!(
                "links: {}",
                l.iter()
                    .map(|(_, u)| u.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        })
        .collect()
}

#[tokio::test]
async fn a_new_session_thinks_aloud_links_canopy_starts_a_run_and_reports_it() {
    let t = agent_t();
    let h = t.hub(agent_over(&t, Over::default()));
    h.adopt().await;
    let res = session(&h, &session_body("created", json!({}))).await;
    assert_eq!(res.status, 200);
    assert_eq!(res.value(), json!({ "kind": "accepted" }));
    h.idle().await;
    let e = first(&h);
    has(
        &e,
        json!({ "key": "iss-9", "short": "ENG-9", "session": "ses-1", "status": "working", "runId": "r1" }),
    );
    assert!(
        model::s(&e, "note")
            .unwrap()
            .contains("context from Linear:")
    );
    assert_eq!(
        said(&t),
        vec![
            "thought: On it: starting a run in web/shop.",
            "links: https://canopy.example/?view=triggers",
            "action: web/shop, on a branch of its own"
        ]
    );
    assert!(
        rec(&t.rec)
            .told
            .iter()
            .all(|(token, s, _)| s == "ses-1" && token == "app-tok")
    );
}

#[tokio::test]
async fn a_rule_with_no_app_takes_no_session_and_a_session_with_no_issue_is_told_why() {
    let t = agent_t();
    t.write_rules(json!({ "rules": [{ "name": "app", "source": "linear", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_APP_HOOK" }] }));
    let h = t.hub(agent_over(&t, Over::default()));
    h.adopt().await;
    has(
        &session(&h, &session_body("created", json!({})))
            .await
            .value(),
        json!({ "kind": "skip" }),
    );
    t.write_rules(app_rule());
    let res = session(
        &h,
        &session_body("created", json!({ "agentSession": { "id": "ses-doc" } })),
    )
    .await;
    has(
        &res.value(),
        json!({ "kind": "skip", "why": "the session is not on an issue" }),
    );
    h.idle().await;
    assert_eq!(
        said(&t),
        vec!["response: canopy works on issues: delegate one to it, or mention it on one."]
    );
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn a_message_while_the_run_works_is_told_to_wait_stop_stops_it_and_a_message_then_carries_it_on()
 {
    let t = agent_t();
    let h = t.hub(agent_over(&t, Over::default()));
    h.adopt().await;
    session(&h, &session_body("created", json!({}))).await;
    h.idle().await;
    rec(&t.rec).told.clear();
    let message = session_body(
        "prompted",
        json!({ "agentActivity": { "body": "also the tooltip" } }),
    );
    session(&h, &message).await;
    h.idle().await;
    assert_eq!(
        said(&t),
        vec![
            "response: The run is still going, and canopy reads a message only once it ends. Stop it to end it now."
        ]
    );
    session(
        &h,
        &session_body("prompted", json!({ "agentActivity": { "signal": "stop" } })),
    )
    .await;
    h.idle().await;
    assert_eq!(rec(&t.rec).stopped, vec!["r1"]);
    h.on_run(&ended(&t.runs()[0], "stopped", None));
    h.idle().await;
    assert!(
        said(&t)
            .last()
            .unwrap()
            .contains("response: Stopped: stopped before it finished. Write here to carry on")
    );
    session(&h, &message).await;
    h.idle().await;
    assert_eq!(rec(&t.rec).follows, vec!["br1:also the tooltip"]);
    has(&first(&h), json!({ "status": "working", "runId": "r2" }));
    assert_eq!(
        said(&t).last().unwrap(),
        "action: web/shop, on a branch of its own"
    );
}

#[tokio::test]
async fn a_message_its_branch_cannot_take_now_is_told_why_and_the_event_stays_stopped() {
    let t = agent_t();
    let h = t.hub(agent_over(
        &t,
        Over {
            follow: Some(Arc::new(|_, _| fut(Err(TriggerError::new(BRANCH_BUSY))))),
            ..Default::default()
        },
    ));
    h.adopt().await;
    session(&h, &session_body("created", json!({}))).await;
    h.idle().await;
    h.on_run(&ended(&t.runs()[0], "stopped", None));
    h.idle().await;
    rec(&t.rec).told.clear();
    let res = session(
        &h,
        &session_body(
            "prompted",
            json!({ "agentActivity": { "body": "also the tooltip" } }),
        ),
    )
    .await;
    assert_eq!(res.value(), json!({ "kind": "accepted" }));
    // the refusal reaches the session a few turns after the follow-up's own queue settles
    h.idle().await;
    turn().await;
    h.idle().await;
    assert_eq!(said(&t), vec![format!("error: {BRANCH_BUSY}")]);
    has(&first(&h), json!({ "status": "stopped", "runId": "r1" }));
}

#[tokio::test]
async fn the_pr_goes_on_the_session_as_a_link_not_a_comment_and_the_merge_moves_the_issue_with_the_apps_token()
 {
    let t = agent_t();
    let comments: Arc<StdMutex<Vec<String>>> = Arc::default();
    let c = comments.clone();
    let h = t.hub(agent_over(
        &t,
        Over {
            link: Some(Arc::new(move |_, _| {
                c.lock().unwrap().push("comment".into());
                fut(Ok(()))
            })),
            ..Default::default()
        },
    ));
    h.adopt().await;
    session(&h, &session_body("created", json!({}))).await;
    h.idle().await;
    let r = t.runs()[0].clone();
    h.on_run(&merge(
        ended(&r, "done", Some("ready")),
        json!({ "result": { "text": "Fixed the badge.", "durationMs": 1, "turns": 1 } }),
    ));
    let url = "https://github.com/a/b/pull/9";
    h.on_prs(&[watch("br1", "r1", 9, url, "open")]);
    h.idle().await;
    h.on_prs(&[watch("br1", "r1", 9, url, "merged")]);
    h.idle().await;
    assert!(comments.lock().unwrap().is_empty());
    let words = said(&t);
    assert!(
        words.contains(&"links: https://github.com/a/b/pull/9".to_string()),
        "{words:?}"
    );
    assert!(words.contains(&"response: Opened [pull request #9](https://github.com/a/b/pull/9).\n\nFixed the badge.".to_string()), "{words:?}");
    assert!(
        words.contains(
            &"response: Merged [pull request #9](https://github.com/a/b/pull/9).".to_string()
        ),
        "{words:?}"
    );
    assert_eq!(rec(&t.rec).resolved, vec!["iss-9:app-tok"]);
    has(
        &first(&h),
        json!({ "status": "merged", "linked": { "at": 1000 }, "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_token_linear_refuses_is_minted_again_once() {
    let t = agent_t();
    let minted = Arc::new(AtomicUsize::new(0));
    let refused = Arc::new(AtomicBool::new(true));
    let (m, f, r) = (minted.clone(), refused.clone(), t.rec.clone());
    let h = t.hub(agent_over(
        &t,
        Over {
            app_token: Some(Arc::new(move || {
                let n = m.fetch_add(1, Ordering::SeqCst) + 1;
                fut(Ok(format!("app-{n}")))
            })),
            agent: Some(Arc::new(move |token, session, say| {
                if f.swap(false, Ordering::SeqCst) {
                    return fut(Err(OutsideError {
                        status: Some(401),
                        message: "Linear answered 401: Authentication required".into(),
                    }));
                }
                rec(&r).told.push((token, session, say));
                fut(Ok(()))
            })),
            ..Default::default()
        },
    ));
    h.adopt().await;
    session(&h, &session_body("created", json!({}))).await;
    h.idle().await;
    assert_eq!(rec(&t.rec).told[0].0, "app-2");
}

#[tokio::test]
async fn an_issue_canopy_already_has_takes_the_session_and_is_told_where_it_stands() {
    let t = agent_t();
    let h = t.hub(agent_over(&t, Over::default()));
    h.adopt().await;
    session(&h, &session_body("created", json!({}))).await;
    h.idle().await;
    rec(&t.rec).told.clear();
    let again = session_body(
        "created",
        json!({ "agentSession": { "id": "ses-2", "issue": { "id": "iss-9", "identifier": "ENG-9", "title": "Fix the sync badge", "team": { "key": "ENG" } } } }),
    );
    session(&h, &again).await;
    h.idle().await;
    assert_eq!(h.list().len(), 1);
    has(&first(&h), json!({ "session": "ses-2", "count": 2 }));
    let sessions: Vec<String> = rec(&t.rec).told.iter().map(|(_, s, _)| s.clone()).collect();
    assert_eq!(sessions, vec!["ses-2", "ses-2", "ses-2"]);
    assert_eq!(
        said(&t).last().unwrap(),
        "response: canopy already has this issue, and its run reads working. Updates come here from now on."
    );
}

/* ---------- installing the linear app ---------- */

fn install_over(o: Over) -> Over {
    Over {
        env: Some(vec![
            ("CANOPY_TRIGGER_APP_HOOK", "h"),
            ("CANOPY_TRIGGER_APP_SECRET", "csecret"),
        ]),
        origin: Some("https://canopy.example".into()),
        ..o
    }
}

/// A query parameter of a reply's location.
fn location_param(r: &Reply, k: &str) -> Option<String> {
    let loc = r.location.clone().unwrap_or_default();
    let q = loc
        .split_once('?')
        .map(|x| x.1.to_string())
        .unwrap_or_default();
    form_urlencoded::parse(q.as_bytes())
        .find(|(name, _)| name == k)
        .map(|(_, v)| v.into_owned())
}

fn page(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

#[tokio::test]
async fn the_rule_says_where_its_install_starts_and_that_sends_the_admin_to_linear_with_a_fresh_state()
 {
    let t = agent_t();
    let h = t.hub(install_over(Over::default()));
    assert_eq!(
        h.info().await["rules"][0]["install"],
        "/api/linear/install?rule=app"
    );
    let res = call(&h, "GET", "/api/linear/install?rule=app", &[], "").await;
    assert_eq!(res.status, 302);
    assert_eq!(location_param(&res, "actor").as_deref(), Some("app"));
    assert_eq!(
        location_param(&res, "redirect_uri").as_deref(),
        Some("https://canopy.example/api/linear/callback")
    );
    assert!(location_param(&res, "state").unwrap().len() > 20);
    assert_eq!(
        call(&h, "GET", "/api/linear/install?rule=nope", &[], "")
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn the_way_back_trades_the_code_once_and_names_the_workspace_to_pin() {
    let t = agent_t();
    let h = t.hub(install_over(Over::default()));
    let state = location_param(
        &call(&h, "GET", "/api/linear/install?rule=app", &[], "").await,
        "state",
    )
    .unwrap();
    let res = call(
        &h,
        "GET",
        &format!("/api/linear/callback?code=c1&state={state}"),
        &[],
        "",
    )
    .await;
    assert_eq!(res.status, 200);
    let p = page(&res);
    assert!(p.contains("canopy is installed in Linear"));
    assert!(
        p.contains("<code>\"organization\": \"org-1\"</code>"),
        "{p}"
    );
    assert_eq!(
        rec(&t.rec).installs,
        vec!["csecret:c1:https://canopy.example/api/linear/callback"]
    );
    let again = call(
        &h,
        "GET",
        &format!("/api/linear/callback?code=c1&state={state}"),
        &[],
        "",
    )
    .await;
    assert_eq!(again.status, 400);
    assert_eq!(rec(&t.rec).installs.len(), 1);
}

#[tokio::test]
async fn an_unknown_stale_or_refused_state_trades_nothing() {
    let t = agent_t();
    let clock = Arc::new(StdMutex::new(1000.0));
    let c = clock.clone();
    let h = t.hub(install_over(Over {
        now: Some(Arc::new(move || *c.lock().unwrap())),
        ..Default::default()
    }));
    assert_eq!(
        call(
            &h,
            "GET",
            "/api/linear/callback?code=c&state=made-up",
            &[],
            ""
        )
        .await
        .status,
        400
    );
    let state = || async {
        location_param(
            &call(&h, "GET", "/api/linear/install?rule=app", &[], "").await,
            "state",
        )
        .unwrap()
    };
    let old = state().await;
    *clock.lock().unwrap() += 11.0 * 60.0 * 1000.0;
    assert_eq!(
        call(
            &h,
            "GET",
            &format!("/api/linear/callback?code=c&state={old}"),
            &[],
            ""
        )
        .await
        .status,
        400
    );
    let denied = state().await;
    let res = call(
        &h,
        "GET",
        &format!("/api/linear/callback?error=access_denied&error_description=%3Cb%3Eno%3C%2Fb%3E&state={denied}"),
        &[],
        "",
    )
    .await;
    assert_eq!(res.status, 400);
    assert!(page(&res).contains("&#60;b&#62;no&#60;/b&#62;"));
    assert!(rec(&t.rec).installs.is_empty());
}

#[tokio::test]
async fn a_delivery_from_another_workspace_is_passed_over_once_the_rule_names_its_own() {
    let t = T::new();
    t.write_rules(json!({ "rules": [{ "name": "app", "source": "linear", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_APP_HOOK", "organization": "org-1" }] }));
    let h = t.hub(install_over(Over {
        problem: Some(Arc::new(|_, _| fut(None))),
        ..Default::default()
    }));
    h.adopt().await;
    let send = |org: &str| {
        let b = json!({ "action": "create", "type": "Issue", "organizationId": org, "webhookTimestamp": 1000, "data": { "id": format!("iss-{org}"), "identifier": "ENG-1", "title": "t", "labelIds": ["l"], "labels": [{ "id": "l", "name": "canopy" }] } }).to_string();
        let h = h.hub.clone();
        async move {
            call(
                &h,
                "POST",
                "/api/hooks/linear/app",
                &[("linear-signature", &sign_with(&b, "h"))],
                &b,
            )
            .await
        }
    };
    assert_eq!(
        send("org-2").await.value(),
        json!({ "kind": "skip", "why": "a delivery from a Linear workspace other than the rule's" })
    );
    has(&send("org-1").await.value(), json!({ "kind": "started" }));
    assert_eq!(h.list().len(), 1);
}

/* ---------- github and forgejo hooks ---------- */

const GH_HOOK: &str = "gh-s3cret";

fn gh_rules(t: &T, extra: Value) {
    let rule = merge(
        json!({ "name": "gh", "source": "github", "repo": "web/shop", "secretEnv": "CANOPY_TRIGGER_GH_HOOK" }),
        extra,
    );
    t.write_rules(json!({ "rules": [rule] }));
}

fn fj_rules(t: &T) {
    t.write_rules(json!({ "rules": [{ "name": "fj", "source": "forgejo", "repo": "web/shop", "api": "https://git.example.com", "secretEnv": "CANOPY_TRIGGER_GH_HOOK" }] }));
}

/// one issue as both services put it in a delivery
fn gh_issue(number: u32, over: Value) -> Value {
    merge(
        json!({ "number": number, "title": format!("Issue {number}"), "body": "Steps: open the settings page.", "state": "open", "html_url": format!("https://git.example.com/o/r/issues/{number}"), "labels": [{ "name": "canopy" }] }),
        over,
    )
}

fn gh_body(over: Value) -> String {
    merge(json!({ "action": "labeled", "label": { "name": "canopy" }, "issue": gh_issue(12, json!({})) }), over).to_string()
}

fn fj_body() -> String {
    json!({ "action": "label_updated", "issue": gh_issue(7, json!({})) }).to_string()
}

async fn github(h: &Triggers, body: &str, sig: Option<&str>, event: &str) -> Reply {
    let sig = sig.map_or_else(
        || format!("sha256={}", sign_with(body, GH_HOOK)),
        String::from,
    );
    call(
        h,
        "POST",
        "/api/hooks/github/gh",
        &[("x-hub-signature-256", &sig), ("x-github-event", event)],
        body,
    )
    .await
}

async fn forgejo(h: &Triggers, body: &str, headers: &[(&str, &str)]) -> Reply {
    call(h, "POST", "/api/hooks/forgejo/fj", headers, body).await
}

async fn forgejo_ok(h: &Triggers, body: &str) -> Reply {
    forgejo(
        h,
        body,
        &[
            ("x-forgejo-signature", &sign_with(body, GH_HOOK)),
            ("x-forgejo-event", "issues"),
        ],
    )
    .await
}

fn issue_over(t: &T, o: Over) -> Over {
    let r = t.rec.clone();
    Over {
        env: Some(vec![("CANOPY_TRIGGER_GH_HOOK", GH_HOOK)]),
        read: o.read.clone().or_else(|| {
            Some(Arc::new(move |inc: Incoming| {
                rec(&r).reads.push(inc.key.clone());
                fut(Ok(Incoming {
                    comments: Some(vec![("eric".into(), "Still happens on main.".into())]),
                    ..inc
                }))
            }))
        }),
        ..o
    }
}

#[tokio::test]
async fn a_signed_labeled_delivery_reads_the_issue_in_full_and_starts_a_run() {
    let t = T::new();
    gh_rules(&t, json!({}));
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    let res = github(&h, &gh_body(json!({})), None, "issues").await;
    assert_eq!(res.status, 200);
    has(&res.value(), json!({ "kind": "started" }));
    let e = first(&h);
    has(
        &e,
        json!({ "key": "12", "short": "#12", "service": "github", "source": "github", "status": "working", "runId": "r1", "link": "https://git.example.com/o/r/issues/12" }),
    );
    let note = model::s(&e, "note").unwrap();
    assert!(note.starts_with("GitHub issue #12 came in."));
    assert!(note.contains("comment by eric:\nStill happens on main."));
    assert_eq!(rec(&t.rec).reads, vec!["12"]);
    assert!(rec(&t.rec).reports.is_empty());
}

#[tokio::test]
async fn a_bad_signature_is_a_401_before_the_body_is_parsed_and_a_body_over_a_mib_a_413() {
    let t = T::new();
    gh_rules(&t, json!({}));
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    assert_eq!(
        github(&h, "{", Some("sha256=bad"), "issues").await.status,
        401
    );
    // GitHub's header carries the sha256= prefix; a bare digest is not it
    let b = gh_body(json!({}));
    assert_eq!(
        github(&h, &b, Some(&sign_with(&b, GH_HOOK)), "issues")
            .await
            .status,
        401
    );
    assert_eq!(
        github(
            &h,
            &b,
            Some(&format!("sha256={}", sign_with(&b, "other"))),
            "issues"
        )
        .await
        .status,
        401
    );
    let big = format!("{{{}", " ".repeat(MAX_BODY));
    assert_eq!(
        github(&h, &big, Some("sha256=bad"), "issues").await.status,
        413
    );
    assert!(h.list().is_empty());
    assert!(rec(&t.rec).reads.is_empty());
}

#[tokio::test]
async fn ping_any_event_but_issues_and_an_issues_event_that_adds_another_label_are_a_quiet_200() {
    let t = T::new();
    gh_rules(&t, json!({}));
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    let ping = json!({ "zen": "Keep it logically awesome.", "hook_id": 1 }).to_string();
    let res = github(&h, &ping, None, "ping").await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.value(),
        json!({ "kind": "skip", "why": "not an issues event" })
    );
    has(
        &github(&h, &gh_body(json!({})), None, "pull_request")
            .await
            .value(),
        json!({ "kind": "skip" }),
    );
    assert_eq!(
        github(
            &h,
            &gh_body(json!({ "label": { "name": "bug" } })),
            None,
            "issues"
        )
        .await
        .value(),
        json!({ "kind": "skip", "why": "no label this rule takes was added to an open issue" })
    );
    assert!(h.list().is_empty());
    assert!(rec(&t.rec).reads.is_empty());
}

#[tokio::test]
async fn a_rule_with_no_secret_has_no_hook_and_one_whose_secret_is_unset_answers_503() {
    let t = T::new();
    gh_rules(&t, json!({ "secretEnv": null }));
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    assert_eq!(
        github(&h, &gh_body(json!({})), None, "issues").await.status,
        404
    );
    gh_rules(&t, json!({ "secretEnv": "CANOPY_TRIGGER_GH_UNSET" }));
    assert_eq!(
        github(&h, &gh_body(json!({})), None, "issues").await.status,
        503
    );
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn a_forgejo_delivery_signs_as_forgejo_or_as_gitea_and_a_second_label_update_on_the_issue_bumps_its_count()
 {
    let t = T::new();
    fj_rules(&t);
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    let b = fj_body();
    has(
        &forgejo_ok(&h, &b).await.value(),
        json!({ "kind": "started" }),
    );
    let gitea = forgejo(
        &h,
        &b,
        &[
            ("x-gitea-signature", &sign_with(&b, GH_HOOK)),
            ("x-gitea-event", "issues"),
        ],
    )
    .await;
    has(&gitea.value(), json!({ "kind": "duplicate" }));
    assert_eq!(h.list().len(), 1);
    has(
        &first(&h),
        json!({ "key": "7", "short": "#7", "service": "forgejo", "count": 2, "runId": "r1" }),
    );
    assert!(
        model::s(&first(&h), "note")
            .unwrap()
            .starts_with("Forgejo issue #7 came in.")
    );
    assert_eq!(t.runs().len(), 1);
    // the issue was read in full once: a redelivery finds its event before any read
    assert_eq!(rec(&t.rec).reads, vec!["7"]);
    let bad = forgejo(
        &h,
        &b,
        &[
            ("x-forgejo-signature", &sign_with(&b, "other")),
            ("x-forgejo-event", "issues"),
        ],
    )
    .await;
    assert_eq!(bad.status, 401);
    let push = forgejo(
        &h,
        &b,
        &[
            ("x-forgejo-signature", &sign_with(&b, GH_HOOK)),
            ("x-forgejo-event", "push"),
        ],
    )
    .await;
    assert_eq!(
        push.value(),
        json!({ "kind": "skip", "why": "not an issues event" })
    );
    assert_eq!(first(&h)["count"], 2);
}

#[tokio::test]
async fn a_forgejo_label_update_on_an_issue_whose_run_failed_bumps_that_event_rather_than_starting_another()
 {
    let t = T::new();
    fj_rules(&t);
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    forgejo_ok(&h, &fj_body()).await;
    h.on_run(&merge(
        ended(&t.runs()[0], "failed", None),
        json!({ "error": "no worktree" }),
    ));
    // the delivery names every label the issue has, not the one that changed
    has(
        &forgejo_ok(&h, &fj_body()).await.value(),
        json!({ "kind": "duplicate" }),
    );
    assert_eq!(h.list().len(), 1);
    has(&first(&h), json!({ "status": "failed", "count": 2 }));
    assert_eq!(t.runs().len(), 1);
    assert_eq!(rec(&t.rec).reads, vec!["7"]);
}

#[tokio::test]
async fn a_github_label_put_back_on_an_issue_whose_run_failed_starts_it_over_since_that_delivery_names_the_label_added()
 {
    let t = T::new();
    gh_rules(&t, json!({}));
    let h = t.hub(issue_over(&t, Over::default()));
    h.adopt().await;
    github(&h, &gh_body(json!({})), None, "issues").await;
    h.on_run(&merge(
        ended(&t.runs()[0], "failed", None),
        json!({ "error": "no worktree" }),
    ));
    has(
        &github(&h, &gh_body(json!({})), None, "issues")
            .await
            .value(),
        json!({ "kind": "started" }),
    );
    assert_eq!(h.list().len(), 2);
    assert_eq!(t.runs().len(), 2);
    assert_eq!(rec(&t.rec).reads, vec!["12", "12"]);
}

#[tokio::test]
async fn an_issue_canopy_cannot_read_in_full_starts_from_the_deliverys_own_text_and_health_hears_why()
 {
    let t = T::new();
    gh_rules(&t, json!({}));
    let h = t.hub(issue_over(
        &t,
        Over {
            read: Some(Arc::new(|_| fut(Err("gh answered 502".into())))),
            ..Default::default()
        },
    ));
    h.adopt().await;
    let res = github(&h, &gh_body(json!({})), None, "issues").await;
    assert_eq!(res.status, 200);
    has(
        &res.value(),
        json!({ "kind": "started", "unread": "cannot read issue #12 in full: gh answered 502" }),
    );
    let e = first(&h);
    has(
        &e,
        json!({ "key": "12", "status": "working", "runId": "r1" }),
    );
    let note = model::s(&e, "note").unwrap();
    assert!(note.contains("description:\nSteps: open the settings page."));
    assert!(note.contains("comments: not read; cannot read issue #12 in full: gh answered 502"));
    assert_eq!(
        rec(&t.rec).reports,
        vec![(
            "gh".to_string(),
            Probe::Fail("cannot read issue #12 in full: gh answered 502".into())
        )]
    );
    // a redelivery finds the event, so a read that keeps failing starts nothing twice
    has(
        &github(&h, &gh_body(json!({})), None, "issues")
            .await
            .value(),
        json!({ "kind": "duplicate" }),
    );
    assert_eq!(t.runs().len(), 1);
}

/* ---------- polling ---------- */

fn candidates(n: usize) -> Vec<Incoming> {
    (1..=n)
        .map(|i| Incoming {
            key: i.to_string(),
            short: Some(format!("#{i}")),
            title: format!("Issue {i}"),
            ..Default::default()
        })
        .collect()
}

/// a rule with no hook secret, so it polls every 15 minutes by default
fn poll_rules(t: &T, extra: Value) {
    let rule = merge(
        json!({ "name": "tracker", "source": "github", "repo": "web/shop" }),
        extra,
    );
    t.write_rules(json!({ "rules": [rule] }));
}

fn poll_t() -> T {
    let t = T::new();
    poll_rules(&t, json!({}));
    t
}

struct Polls {
    listed: Arc<AtomicUsize>,
}

/// `pollHub(over)`: sixty candidates, each read as it is, and every result recorded.
fn poll_over(t: &T, o: Over) -> (Over, Polls) {
    let listed = Arc::new(AtomicUsize::new(0));
    let (l, r) = (listed.clone(), t.rec.clone());
    let over = Over {
        list: o.list.clone().or_else(|| {
            Some(Arc::new(move |_| {
                l.fetch_add(1, Ordering::SeqCst);
                fut(Ok(candidates(60)))
            }))
        }),
        read: o.read.clone().or_else(|| {
            Some(Arc::new(move |inc: Incoming| {
                rec(&r).reads.push(inc.key.clone());
                fut(Ok(inc))
            }))
        }),
        ..o
    };
    (over, Polls { listed })
}

fn keys(h: &Triggers) -> Vec<String> {
    h.list().iter().map(key).collect()
}

#[tokio::test]
async fn a_poll_takes_the_oldest_50_of_60_candidates_reads_each_in_full_and_leaves_the_newer_ten_for_the_next_tick()
 {
    let t = poll_t();
    let (o, p) = poll_over(&t, Over::default());
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    let oldest: Vec<String> = candidates(50).into_iter().map(|i| i.key).collect();
    assert_eq!(keys(&h), oldest);
    assert_eq!(p.listed.load(Ordering::SeqCst), 1);
    assert_eq!(rec(&t.rec).reads, oldest);
    assert_eq!(t.runs().len(), 50);
    assert_eq!(
        rec(&t.rec).reports,
        vec![("tracker".to_string(), Probe::Pass)]
    );
    // the next poll lists the same sixty: the fifty with events are skipped before any read
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 60);
    assert_eq!(rec(&t.rec).reads.len(), 60);
    assert!(
        h.list()
            .iter()
            .all(|e| e["source"] == "github" && e["service"] == "github")
    );
}

#[tokio::test]
async fn only_the_flows_lock_holder_polls() {
    let t = poll_t();
    let (o, p) = poll_over(&t, Over::default());
    let h = t.hub(o);
    h.poll("tracker").await.unwrap();
    assert_eq!(p.listed.load(Ordering::SeqCst), 0);
    assert!(h.list().is_empty());
    assert!(rec(&t.rec).reports.is_empty());
}

#[tokio::test]
async fn a_poll_still_out_is_not_started_again() {
    let t = poll_t();
    let listed = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let (l, rel) = (listed.clone(), release.clone());
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(move |_| {
                let n = l.fetch_add(1, Ordering::SeqCst) + 1;
                let rel = rel.clone();
                // only the first list waits to be answered
                Box::pin(async move {
                    if n == 1 {
                        rel.notified().await;
                    }
                    Ok(candidates(2))
                })
            })),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    let hub = h.hub.clone();
    let first_poll = tokio::spawn(async move { hub.poll("tracker").await });
    // the list call comes after the rules are read, so wait for it before answering
    while listed.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    h.poll("tracker").await.unwrap();
    release.notify_one();
    first_poll.await.unwrap().unwrap();
    assert_eq!(listed.load(Ordering::SeqCst), 1);
    assert_eq!(h.list().len(), 2);
    // once it is back, a poll runs again
    h.poll("tracker").await.unwrap();
    assert_eq!(listed.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_list_that_fails_is_one_health_line_and_no_event() {
    let t = poll_t();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(|_| fut(Err("gh: HTTP 502".into())))),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    assert!(h.list().is_empty());
    assert_eq!(
        rec(&t.rec).reports,
        vec![("tracker".to_string(), Probe::Fail("gh: HTTP 502".into()))]
    );
}

#[tokio::test]
async fn an_issue_that_cannot_be_read_in_full_is_left_out_and_health_hears_once() {
    let t = poll_t();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(|_| fut(Ok(candidates(3))))),
            read: Some(Arc::new(|inc: Incoming| {
                fut(if inc.key == "2" {
                    Err("gh answered 500".into())
                } else {
                    Ok(inc)
                })
            })),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    assert_eq!(keys(&h), vec!["1", "3"]);
    assert_eq!(
        rec(&t.rec).reports,
        vec![(
            "tracker".to_string(),
            Probe::Fail("cannot read issue #2 in full: gh answered 500".into())
        )]
    );
}

#[tokio::test]
async fn the_tick_delivers_the_notes_reminders_on_the_lock_holder_alone_fr_020() {
    let t = T::new();
    let reminded: Arc<StdMutex<Vec<f64>>> = Arc::default();
    let clock = Arc::new(StdMutex::new(5000.0));
    let (rm, c) = (reminded.clone(), clock.clone());
    let h = t.hub(Over {
        now: Some(Arc::new(move || *c.lock().unwrap())),
        remind: Some(Arc::new(move |now| {
            rm.lock().unwrap().push(now);
            fut(Ok(()))
        })),
        ..Default::default()
    });
    // not keeping: the pump runs, the clock's work does not
    h.tick().await;
    assert!(reminded.lock().unwrap().is_empty());
    h.adopt().await;
    h.tick().await;
    *clock.lock().unwrap() = 6000.0;
    h.tick().await;
    assert_eq!(*reminded.lock().unwrap(), vec![5000.0, 6000.0]);
    // a failed delivery is logged, never the tick's end
    let loud = t.hub(Over {
        remind: Some(Arc::new(|_| fut(Err("disk full".into())))),
        ..Default::default()
    });
    loud.adopt().await;
    loud.tick().await;
}

fn clock(t: f64) -> (Arc<StdMutex<f64>>, Arc<dyn Fn() -> f64 + Send + Sync>) {
    let c = Arc::new(StdMutex::new(t));
    let d = c.clone();
    (c, Arc::new(move || *d.lock().unwrap()))
}

#[tokio::test]
async fn the_tick_polls_a_rule_when_its_cron_comes_due_and_info_says_when_next() {
    let t = poll_t();
    let (c, now) = clock(at("2026-10-26T10:03:00Z"));
    let (o, p) = poll_over(
        &t,
        Over {
            now: Some(now),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    let quarter = at("2026-10-26T10:15:00Z");
    has(&h.info().await["rules"][0]["nextFire"], json!(quarter));
    let got = call(&h, "GET", "/api/triggers", &[], "").await.value();
    has(&got["rules"][0]["nextFire"], json!(quarter));
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 0);
    *c.lock().unwrap() = quarter + 20_000.0;
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 1);
    has(
        &h.info().await["rules"][0]["nextFire"],
        json!(at("2026-10-26T10:30:00Z")),
    );
    // an hour asleep is one poll, not four
    *c.lock().unwrap() = at("2026-10-26T11:31:00Z");
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 2);
    // a rule with a hook secret and no poll line never polls, and names no next fire
    t.rules(json!({}));
    assert!(h.info().await["rules"][0].get("nextFire").is_none());
    *c.lock().unwrap() += 3_600_000.0;
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_rules_own_cron_line_is_the_one_followed() {
    let t = T::new();
    poll_rules(
        &t,
        json!({ "secretEnv": "CANOPY_TRIGGER_GH_HOOK", "poll": "0 9 * * 1-5" }),
    );
    let (c, now) = clock(at("2026-10-26T08:00:00Z"));
    let (o, p) = poll_over(
        &t,
        Over {
            now: Some(now),
            env: Some(vec![("CANOPY_TRIGGER_GH_HOOK", "s")]),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    has(
        &h.info().await["rules"][0]["nextFire"],
        json!(at("2026-10-26T09:00:00Z")),
    );
    *c.lock().unwrap() = at("2026-10-26T08:59:00Z");
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 0);
    *c.lock().unwrap() = at("2026-10-26T09:00:05Z");
    h.tick().await;
    assert_eq!(p.listed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn post_api_triggers_poll_runs_one_poll_now_and_refuses_what_it_cannot_poll() {
    let t = poll_t();
    let listed = Arc::new(AtomicUsize::new(0));
    let l = listed.clone();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(move |_| {
                l.fetch_add(1, Ordering::SeqCst);
                fut(Ok(candidates(1)))
            })),
            ..Default::default()
        },
    );
    let h = t.hub(o.clone());
    h.adopt().await;
    let post = |hub: Arc<Triggers>, body: Value| async move {
        call(&hub, "POST", "/api/triggers/poll", &[], &body.to_string()).await
    };
    let res = post(h.hub.clone(), json!({ "rule": "tracker" })).await;
    assert_eq!(res.status, 200);
    assert_eq!(res.value(), json!({ "ok": true }));
    assert_eq!(h.list().len(), 1);
    assert_eq!(
        post(h.hub.clone(), json!({ "rule": "nope" })).await.status,
        404
    );
    assert_eq!(post(h.hub.clone(), json!({})).await.status, 400);
    t.rules(json!({}));
    let refused = post(h.hub.clone(), json!({ "rule": "shop" })).await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.value(),
        json!({ "error": "a sentry rule has no issues to poll" })
    );
    poll_rules(&t, json!({}));
    let cold = t.hub(o);
    assert_eq!(
        post(cold.hub.clone(), json!({ "rule": "tracker" }))
            .await
            .status,
        503
    );
    assert_eq!(listed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_issue_with_an_event_in_any_state_is_left_alone_by_the_next_poll_a_dismiss_lets_the_poll_take_it_again()
 {
    let t = poll_t();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(|_| fut(Ok(candidates(1))))),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 1);
    h.on_run(&merge(
        ended(&t.runs()[0], "failed", None),
        json!({ "error": "no worktree" }),
    ));
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 1);
    has(&first(&h), json!({ "status": "failed", "count": 1 }));
    assert_eq!(rec(&t.rec).reads, vec!["1"]);
    assert_eq!(t.runs().len(), 1);
    h.dismiss(&id(&first(&h))).await.unwrap();
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 1);
    has(&first(&h), json!({ "status": "working", "count": 1 }));
    assert_eq!(t.runs().len(), 2);
}

#[tokio::test]
async fn an_ignored_issue_is_one_ignored_event_not_one_per_poll() {
    let t = poll_t();
    poll_rules(&t, json!({ "ignore": ["issue 1"] }));
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(|_| fut(Ok(candidates(1))))),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 1);
    has(&first(&h), json!({ "status": "ignored", "count": 1 }));
    assert_eq!(rec(&t.rec).reads, vec!["1"]);
}

#[tokio::test]
async fn fifty_known_issues_in_front_of_a_new_one_do_not_hide_it_the_known_are_dropped_before_the_cap()
 {
    let t = poll_t();
    let n = Arc::new(AtomicUsize::new(50));
    let m = n.clone();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(move |_| {
                fut(Ok(candidates(m.load(Ordering::SeqCst))))
            })),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    h.adopt().await;
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 50);
    n.store(51, Ordering::SeqCst);
    h.poll("tracker").await.unwrap();
    assert_eq!(h.list().len(), 51);
    assert_eq!(rec(&t.rec).reads.len(), 51);
    assert_eq!(rec(&t.rec).reads[50], "51");
}

#[tokio::test]
async fn a_failed_listing_is_reported_under_its_own_rule_and_the_other_rules_poll_stays_clean() {
    let t = poll_t();
    let (o, _) = poll_over(
        &t,
        Over {
            list: Some(Arc::new(|rule: TriggerRule| {
                fut(if rule.name == "a" {
                    Err("gh: 502".into())
                } else {
                    Ok(vec![])
                })
            })),
            ..Default::default()
        },
    );
    let h = t.hub(o);
    t.write_rules(json!({ "rules": [{ "name": "a", "source": "github", "repo": "web/shop" }, { "name": "b", "source": "github", "repo": "web/shop" }] }));
    h.adopt().await;
    h.poll("a").await.unwrap();
    h.poll("b").await.unwrap();
    assert_eq!(
        rec(&t.rec).reports,
        vec![
            ("a".to_string(), Probe::Fail("gh: 502".into())),
            ("b".to_string(), Probe::Pass)
        ]
    );
}

#[tokio::test]
async fn ruleschanged_fires_with_the_names_when_triggers_json_changes_once_per_change() {
    let t = poll_t();
    let (o, _) = poll_over(&t, Over::default());
    let h = t.hub(o);
    h.load_rules().await;
    h.load_rules().await;
    assert_eq!(rec(&t.rec).changes, vec![vec!["tracker".to_string()]]);
    t.write_rules(json!({ "rules": [{ "name": "a", "source": "github", "repo": "web/shop" }, { "name": "b", "source": "github", "repo": "web/shop" }] }));
    h.load_rules().await;
    h.load_rules().await;
    assert_eq!(
        rec(&t.rec).changes,
        vec![
            vec!["tracker".to_string()],
            vec!["a".to_string(), "b".to_string()]
        ]
    );
}

/* ---------- landing ---------- */

fn landed_entry(id: &str, state: &str, head: Option<&str>) -> Value {
    let mut e = json!({ "id": id, "repoId": "web/shop", "repoPath": "/dev/web/shop", "branch": "run/fix", "target": "main", "dir": "/tmp/run", "note": "fix", "state": state, "tries": 0, "queuedAt": 1, "updatedAt": 9, "landedAt": 9 });
    if let Some(h) = head {
        e["head"] = json!(h);
    }
    e
}

fn notice(over: Value) -> Value {
    merge(
        json!({ "id": "n", "entry": "br1", "repoId": "web/shop", "branch": "run/fix", "note": "", "kind": "landed", "at": 11 }),
        over,
    )
}

/// a hub with one Forgejo event committed on br1, waiting on the queue
async fn ready_hub(t: &T) -> H {
    t.write_rules(json!({ "rules": [{ "name": "fj", "source": "forgejo", "repo": "web/shop", "api": "https://git.example.com" }] }));
    let h = t.hub(Over::default());
    h.adopt().await;
    h.fire("fj", "Show the last sync time", None).await.unwrap();
    h.on_run(&ended(&t.runs()[0], "done", Some("ready")));
    has(
        &first(&h),
        json!({ "service": "forgejo", "status": "ready", "branch": "br1" }),
    );
    h
}

#[tokio::test]
async fn a_forgejo_event_is_merged_once_the_queue_lands_its_branch_by_the_entry() {
    let t = T::new();
    let h = ready_hub(&t).await;
    h.on_landing(&[], &[landed_entry("br1", "landed", None)]);
    has(&first(&h), json!({ "status": "merged", "endedAt": 9 }));
    assert!(first(&h).get("pr").is_none());
}

#[tokio::test]
async fn or_by_the_landed_notice_as_a_caller_without_entries_sends_it() {
    let t = T::new();
    let h = ready_hub(&t).await;
    h.on_landing(&[notice(json!({}))], &[]);
    has(&first(&h), json!({ "status": "merged", "endedAt": 11 }));
}

#[tokio::test]
async fn a_held_notice_still_says_why_the_branch_waits() {
    let t = T::new();
    let h = ready_hub(&t).await;
    h.on_landing(
        &[notice(
            json!({ "kind": "held", "why": "main moved under it" }),
        )],
        &[landed_entry("br1", "waiting", None)],
    );
    has(
        &first(&h),
        json!({ "status": "ready", "reason": "main moved under it" }),
    );
}

/* ---------- writing back ---------- */

fn write_over(o: Over) -> Over {
    Over {
        env: Some(vec![("CANOPY_TRIGGER_GH_HOOK", GH_HOOK)]),
        ..o
    }
}

fn gh_rule(t: &T, extra: Value) {
    gh_rules(t, extra);
}

fn plain_issue(number: u32) -> Value {
    json!({ "number": number, "title": format!("Issue {number}"), "body": "Steps.", "state": "open", "html_url": format!("https://git.example.com/o/r/issues/{number}"), "labels": [{ "name": "canopy" }] })
}

/// delivers issue `number` to the rule, GitHub's way or Forgejo's
async fn deliver_issue(h: &Triggers, source: &str, number: u32) {
    let res = if source == "github" {
        let b = json!({ "action": "labeled", "label": { "name": "canopy" }, "issue": plain_issue(number) }).to_string();
        github(h, &b, None, "issues").await
    } else {
        let b = json!({ "action": "label_updated", "issue": plain_issue(number) }).to_string();
        forgejo_ok(h, &b).await
    };
    assert_eq!(res.status, 200, "{}", page(&res));
}

/// the event's run, done and committed on its branch
fn ready(h: &Triggers, r: &Value) {
    h.on_run(&ended(r, "done", Some("ready")));
}

fn pr_of(r: &Value, status: &str) -> Value {
    json!({ "id": r["branch"]["origin"], "runId": r["id"], "branch": r["branch"]["name"], "number": 3, "url": "https://github.com/o/r/pull/3", "state": { "status": status } })
}

fn landed_of(r: &Value) -> Value {
    let mut e = landed_entry(
        r["branch"]["origin"].as_str().unwrap(),
        "landed",
        Some("1a2b3c4d5e6f7890"),
    );
    e["branch"] = r["branch"]["name"].clone();
    e["dir"] = json!("/d");
    e
}

/// `held()`: a gate a fake waits at until the test lets it through.
fn gate() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(0))
}

async fn pass(g: &Semaphore) {
    if let Ok(p) = g.acquire().await {
        p.forget();
    }
}

async fn stale_epoch_after_rule_loading(action: &str, readopt: bool) {
    let t = T::new();
    gh_rule(&t, json!({}));
    let h = t.hub(write_over(Over::default()));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    h.idle().await;
    let r = t.runs()[0].clone();
    if action != "note" {
        ready(&h, &r);
    }
    let (entered, gated) = (Arc::new(Notify::new()), gate());
    let (e2, g2) = (entered.clone(), gated.clone());
    *h.load_hook.lock().unwrap() = Some(Arc::new(move |_| {
        let (e, g) = (e2.clone(), g2.clone());
        Box::pin(async move {
            e.notify_one();
            pass(&g).await;
            Ok(())
        })
    }));
    match action {
        "close" => h.on_landing(&[], &[landed_of(&r)]),
        "link" => h.on_prs(&[pr_of(&r, "open")]),
        _ => h.on_run(&merge(
            ended(&r, "failed", None),
            json!({ "error": "failed locally" }),
        )),
    }
    entered.notified().await;
    h.detach();
    *h.load_hook.lock().unwrap() = None;
    if readopt {
        h.adopt().await;
    }
    gated.add_permits(1000);
    h.idle().await;
    assert!(rec(&t.rec).written.is_empty(), "{action} {readopt}");
    assert!(first(&h).get("resolved").is_none());
    assert!(first(&h).get("linked").is_none());
}

#[tokio::test]
async fn close_ignores_a_stale_epoch_after_rule_loading() {
    stale_epoch_after_rule_loading("close", false).await;
}

#[tokio::test]
async fn close_ignores_a_stale_epoch_after_rule_loading_and_re_adoption() {
    stale_epoch_after_rule_loading("close", true).await;
}

#[tokio::test]
async fn link_ignores_a_stale_epoch_after_rule_loading() {
    stale_epoch_after_rule_loading("link", false).await;
}

#[tokio::test]
async fn link_ignores_a_stale_epoch_after_rule_loading_and_re_adoption() {
    stale_epoch_after_rule_loading("link", true).await;
}

#[tokio::test]
async fn note_ignores_a_stale_epoch_after_rule_loading() {
    stale_epoch_after_rule_loading("note", false).await;
}

#[tokio::test]
async fn note_ignores_a_stale_epoch_after_rule_loading_and_re_adoption() {
    stale_epoch_after_rule_loading("note", true).await;
}

async fn stale_epoch_after_the_remote_check(readopt: bool) {
    let t = T::new();
    fj_rules(&t);
    let (entered, remote) = (Arc::new(Notify::new()), gate());
    let (e2, r2) = (entered.clone(), remote.clone());
    let h = t.hub(write_over(Over {
        missing: Some(Arc::new(move |_, _, _| {
            let (e, r) = (e2.clone(), r2.clone());
            Box::pin(async move {
                e.notify_one();
                pass(&r).await;
                None
            })
        })),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "forgejo", 7).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.idle().await;
    h.on_landing(&[], &[landed_of(&r)]);
    entered.notified().await;
    h.detach();
    if readopt {
        h.adopt().await;
    }
    remote.add_permits(1000);
    h.idle().await;
    assert!(rec(&t.rec).written.is_empty());
    assert!(first(&h).get("resolved").is_none());
}

#[tokio::test]
async fn close_ignores_a_stale_epoch_after_the_remote_check() {
    stale_epoch_after_the_remote_check(false).await;
}

#[tokio::test]
async fn close_ignores_a_stale_epoch_after_the_remote_check_and_re_adoption() {
    stale_epoch_after_the_remote_check(true).await;
}

async fn drains_an_issued_write(action: &str, fails: bool) {
    let t = T::new();
    gh_rule(&t, json!({}));
    let issued = Arc::new(AtomicUsize::new(0));
    let (entered, effect) = (Arc::new(Notify::new()), gate());
    let (i2, e2, f2) = (issued.clone(), entered.clone(), effect.clone());
    let h = t.hub(write_over(Over {
        write: Some(Arc::new(move |_, _| {
            let (i, e, f) = (i2.clone(), e2.clone(), f2.clone());
            Box::pin(async move {
                i.fetch_add(1, Ordering::SeqCst);
                e.notify_one();
                pass(&f).await;
                if fails {
                    Err("old epoch failure".into())
                } else {
                    Ok(())
                }
            })
        })),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    let r = t.runs()[0].clone();
    if action != "note" {
        ready(&h, &r);
    }
    h.idle().await;
    match action {
        "close" => h.on_landing(&[], &[landed_of(&r)]),
        "link" => h.on_prs(&[pr_of(&r, "open")]),
        _ => h.on_run(&merge(
            ended(&r, "failed", None),
            json!({ "error": "failed locally" }),
        )),
    }
    entered.notified().await;
    h.detach();
    h.adopt().await;
    let hub = h.hub.clone();
    let idle = tokio::spawn(async move { hub.idle().await });
    turn().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !idle.is_finished(),
        "{action} {fails}: idle did not wait for the write"
    );
    effect.add_permits(1000);
    idle.await.unwrap();
    assert_eq!(issued.load(Ordering::SeqCst), 1);
    assert!(first(&h).get("resolved").is_none());
    assert!(first(&h).get("linked").is_none());
}

#[tokio::test]
async fn close_drains_an_issued_write_and_suppresses_its_stale_success_mark_after_re_adoption() {
    drains_an_issued_write("close", false).await;
}

#[tokio::test]
async fn close_drains_an_issued_write_and_suppresses_its_stale_error_mark_after_re_adoption() {
    drains_an_issued_write("close", true).await;
}

#[tokio::test]
async fn link_drains_an_issued_write_and_suppresses_its_stale_success_mark_after_re_adoption() {
    drains_an_issued_write("link", false).await;
}

#[tokio::test]
async fn link_drains_an_issued_write_and_suppresses_its_stale_error_mark_after_re_adoption() {
    drains_an_issued_write("link", true).await;
}

#[tokio::test]
async fn note_drains_an_issued_write_and_suppresses_its_stale_success_mark_after_re_adoption() {
    drains_an_issued_write("note", false).await;
}

#[tokio::test]
async fn note_drains_an_issued_write_and_suppresses_its_stale_error_mark_after_re_adoption() {
    drains_an_issued_write("note", true).await;
}

#[tokio::test]
async fn a_queued_write_captures_its_scheduling_epoch_and_cannot_revive_after_re_adoption() {
    let t = T::new();
    gh_rule(&t, json!({}));
    let issued: Arc<StdMutex<Vec<String>>> = Arc::default();
    let (entered, effect) = (Arc::new(Notify::new()), gate());
    let (i2, e2, f2) = (issued.clone(), entered.clone(), effect.clone());
    let h = t.hub(write_over(Over {
        write: Some(Arc::new(move |e, _| {
            let (i, en, f) = (i2.clone(), e2.clone(), f2.clone());
            Box::pin(async move {
                i.lock().unwrap().push(key(&e));
                en.notify_one();
                pass(&f).await;
                Ok(())
            })
        })),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    deliver_issue(&h, "github", 13).await;
    let (one, two) = (t.runs()[0].clone(), t.runs()[1].clone());
    ready(&h, &one);
    ready(&h, &two);
    h.idle().await;
    h.on_prs(&[pr_of(&one, "open"), pr_of(&two, "open")]);
    entered.notified().await;
    h.detach();
    h.adopt().await;
    effect.add_permits(1000);
    h.idle().await;
    assert_eq!(*issued.lock().unwrap(), vec!["12"]);
    assert!(h.list().iter().all(|e| e.get("linked").is_none()));
}

#[tokio::test]
async fn a_github_prs_open_is_commented_on_the_issue_once_and_its_merge_closes_the_issue() {
    let t = T::new();
    gh_rule(&t, json!({}));
    let h = t.hub(write_over(Over::default()));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_prs(&[pr_of(&r, "open")]);
    h.on_prs(&[pr_of(&r, "open")]);
    h.idle().await;
    assert_eq!(
        rec(&t.rec).written,
        vec!["12:comment:Opened #3 from run/x."]
    );
    has(
        &first(&h),
        json!({ "status": "review", "linked": { "at": 1000 } }),
    );
    h.on_prs(&[pr_of(&r, "merged")]);
    h.on_prs(&[pr_of(&r, "merged")]);
    h.idle().await;
    assert_eq!(
        rec(&t.rec).written,
        vec!["12:comment:Opened #3 from run/x.", "12:close:Fixed by #3."]
    );
    has(
        &first(&h),
        json!({ "status": "merged", "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_run_that_commits_nothing_or_fails_is_explained_on_the_issue() {
    let t = T::new();
    gh_rule(&t, json!({}));
    let h = t.hub(write_over(Over {
        origin: Some("https://canopy.example".into()),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    h.on_run(&ended(&t.runs()[0], "done", Some("nothing")));
    h.idle().await;
    let retry = "\n\nTo try again, use Retry on [canopy's triggers page](https://canopy.example/?view=triggers).";
    assert_eq!(
        rec(&t.rec).written,
        vec![format!(
            "12:comment:canopy ran on this issue and committed nothing.{retry}"
        )]
    );
    deliver_issue(&h, "github", 13).await;
    h.on_run(&merge(
        ended(&t.runs()[1], "failed", None),
        json!({ "error": "no worktree" }),
    ));
    h.idle().await;
    assert_eq!(
        rec(&t.rec).written[1],
        format!("13:comment:canopy's run on this issue failed: no worktree.{retry}")
    );
}

#[tokio::test]
async fn a_forgejo_events_landing_closes_the_issue_naming_the_landed_commit_once() {
    let t = T::new();
    fj_rules(&t);
    let asked: Arc<StdMutex<Vec<String>>> = Arc::default();
    let a = asked.clone();
    let h = t.hub(write_over(Over {
        missing: Some(Arc::new(move |repo, target, head| {
            a.lock()
                .unwrap()
                .push(format!("{}:{target}:{head}", repo.id));
            fut(None)
        })),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "forgejo", 7).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_landing(&[], &[landed_of(&r)]);
    h.on_landing(&[], &[landed_of(&r)]);
    h.idle().await;
    assert_eq!(
        rec(&t.rec).written,
        vec!["7:close:Fixed by 1a2b3c4 on main."]
    );
    assert_eq!(
        *asked.lock().unwrap(),
        vec!["web/shop:main:1a2b3c4d5e6f7890"]
    );
    has(
        &first(&h),
        json!({ "status": "merged", "resolved": { "at": 1000 } }),
    );
}

#[tokio::test]
async fn a_landing_the_remote_has_not_got_yet_says_so_in_the_close_since_the_queue_never_pushes() {
    let t = T::new();
    fj_rules(&t);
    let h = t.hub(write_over(Over {
        missing: Some(Arc::new(|_, _, _| fut(Some("origin".into())))),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "forgejo", 7).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_landing(&[], &[landed_of(&r)]);
    h.idle().await;
    assert_eq!(
        rec(&t.rec).written,
        vec!["7:close:Fixed by 1a2b3c4 on main, not yet pushed to origin."]
    );
}

#[tokio::test]
async fn write_false_writes_nothing() {
    let t = T::new();
    gh_rule(&t, json!({ "write": false }));
    let h = t.hub(write_over(Over::default()));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_prs(&[pr_of(&r, "open")]);
    h.on_prs(&[pr_of(&r, "merged")]);
    h.idle().await;
    assert!(rec(&t.rec).written.is_empty());
    has(&first(&h), json!({ "status": "merged" }));
    assert!(first(&h).get("resolved").is_none());
    assert!(first(&h).get("linked").is_none());
}

#[tokio::test]
async fn a_test_fire_writes_nothing_either() {
    let t = T::new();
    gh_rule(&t, json!({}));
    let h = t.hub(write_over(Over::default()));
    h.adopt().await;
    h.fire("gh", "Show the last sync time", None).await.unwrap();
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_prs(&[pr_of(&r, "merged")]);
    h.idle().await;
    assert!(rec(&t.rec).written.is_empty());
    has(
        &first(&h),
        json!({ "status": "merged", "source": "manual" }),
    );
}

#[tokio::test]
async fn a_refused_close_stays_on_the_event_and_the_next_event_still_delivers() {
    let t = T::new();
    fj_rules(&t);
    let h = t.hub(write_over(Over {
        write: Some(Arc::new(|_, _| fut(Err("Forgejo answered 401".into())))),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "forgejo", 7).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_landing(&[], &[landed_of(&r)]);
    h.idle().await;
    has(
        &first(&h),
        json!({ "status": "merged", "resolved": { "error": "Forgejo answered 401" } }),
    );
    deliver_issue(&h, "forgejo", 8).await;
    let eight = h.list().into_iter().find(|e| e["key"] == "8").unwrap();
    has(&eight, json!({ "status": "working", "runId": "r2" }));
}

#[tokio::test]
async fn a_refused_comment_stays_on_the_event_as_the_links_error() {
    let t = T::new();
    gh_rule(&t, json!({}));
    let h = t.hub(write_over(Over {
        write: Some(Arc::new(|_, _| fut(Err("HTTP 403: Forbidden".into())))),
        ..Default::default()
    }));
    h.adopt().await;
    deliver_issue(&h, "github", 12).await;
    let r = t.runs()[0].clone();
    ready(&h, &r);
    h.on_prs(&[pr_of(&r, "open")]);
    h.idle().await;
    has(
        &first(&h),
        json!({ "status": "review", "linked": { "error": "HTTP 403: Forbidden" } }),
    );
}

/* ---------- triggers-stall.test.ts: the stall watchdog's events ---------- */

const HOUR: f64 = 3_600_000.0;

fn nov2(h: i8) -> f64 {
    at(&format!("2026-11-02T{h:02}:00:00Z"))
}

fn stall_event(over: Value) -> Value {
    merge(
        json!({ "id": "e1", "rule": "shop", "source": "github", "service": "github", "key": "12", "short": "#12", "title": "Login breaks", "note": "", "repoId": "web/shop", "workflow": "issue-fix", "status": "working", "count": 1, "firstAt": 1, "lastAt": 1 }),
        over,
    )
}

fn stall_over(now: Arc<dyn Fn() -> f64 + Send + Sync>, o: Over) -> Over {
    Over {
        env: Some(vec![]),
        problem: Some(Arc::new(|_, _| fut(None))),
        start: Some(Arc::new(|_, _, _, _| {
            fut(Ok(StartOutcome::Busy("no starts here".into())))
        })),
        resume: Some(Arc::new(|_, _| {
            fut(Ok(Resumed::Run(json!({ "id": "r9", "status": "working" }))))
        })),
        run_known: Some(Arc::new(|_| true)),
        now: Some(now),
        ..o
    }
}

#[tokio::test]
async fn a_resumed_run_carries_the_event_a_stall_left_for_eric_reads_stalled_and_stays_so_resume_clears_it()
 {
    let t = T::new();
    t.kept(json!([stall_event(
        json!({ "runId": "r1", "branch": "b1" })
    )]));
    let (_c, now) = clock(nov2(3));
    let h = t.hub(stall_over(now, Over::default()));
    h.adopt().await;
    h.carried(&json!({ "id": "r1" }), &json!({ "id": "r2" }));
    has(
        &h.get("e1").unwrap(),
        json!({ "runId": "r2", "status": "working" }),
    );
    h.stalled(&json!({ "id": "r2" }), "it went quiet twice");
    has(
        &h.get("e1").unwrap(),
        json!({ "status": "stalled", "needsYou": "it went quiet twice", "reason": "it went quiet twice" }),
    );
    // the stopped run's worktree read comes after: the event stays stalled
    h.on_run(&json!({ "id": "r2", "status": "stopped", "stall": { "warned": 1, "stopped": 2 }, "branch": { "origin": "b1", "state": "ready" } }));
    assert_eq!(h.get("e1").unwrap()["status"], "stalled");
    let resumed = h.resume("e1", None).await.unwrap();
    has(&resumed, json!({ "status": "working", "runId": "r9" }));
    assert!(resumed.get("needsYou").is_none());
}

#[tokio::test]
async fn an_event_on_a_pr_is_the_pr_watchs_to_word() {
    let t = T::new();
    t.kept(json!([stall_event(json!({ "runId": "r1", "branch": "b1", "status": "review", "pr": { "number": 7, "url": "u" } }))]));
    let (_c, now) = clock(nov2(3));
    let h = t.hub(stall_over(now, Over::default()));
    h.adopt().await;
    h.stalled(&json!({ "id": "r1" }), "quiet");
    assert_eq!(h.get("e1").unwrap()["status"], "review");
}

fn needy() -> Value {
    json!([
        stall_event(
            json!({ "id": "e1", "short": "#12", "status": "stalled", "needsYou": "it went quiet twice", "lastAt": 10 })
        ),
        stall_event(
            json!({ "id": "e2", "short": "#13", "key": "13", "status": "review", "needsYou": "it touches files that need your approval (infra/); merge it on GitHub yourself", "lastAt": 20, "pr": { "number": 3, "url": "u" } })
        ),
        stall_event(
            json!({ "id": "e3", "short": "#14", "key": "14", "status": "merged", "endedAt": at("2026-11-01T15:00:00Z"), "lastAt": 5 })
        ),
        stall_event(
            json!({ "id": "e4", "short": "#15", "key": "15", "status": "merged", "endedAt": at("2026-10-30T15:00:00Z"), "lastAt": 4 })
        ),
    ])
}

const LINE: &str = "2 issues need you: #13 approval, #12 stalled; 1 merged yesterday";

fn dms_over(dms: &Arc<StdMutex<Vec<String>>>) -> Option<RangerF> {
    let d = dms.clone();
    Some(Arc::new(move |text| {
        d.lock().unwrap().push(text);
        fut(Ok(true))
    }))
}

#[tokio::test]
async fn written_once_at_the_sweeps_hour_broadcast_and_dmed_to_the_ranger() {
    let t = T::new();
    t.kept(needy());
    let dms: Arc<StdMutex<Vec<String>>> = Arc::default();
    let (c, now) = clock(nov2(3));
    let mut h = t.hub(stall_over(
        now,
        Over {
            ranger: dms_over(&dms),
            ..Default::default()
        },
    ));
    h.adopt().await;
    h.tick().await;
    assert!(h.info().await.get("digest").is_none());
    *c.lock().unwrap() = nov2(4);
    h.tick().await;
    has(
        &h.info().await["digest"],
        json!({ "at": nov2(4), "text": LINE, "ids": ["e2", "e1"] }),
    );
    assert_eq!(
        *dms.lock().unwrap(),
        vec![canopy_core::digest::ranger_digest(LINE)]
    );
    assert!(h.frames().iter().any(|f| f["digest"]["text"] == LINE));
    *c.lock().unwrap() += HOUR;
    h.tick().await;
    assert_eq!(dms.lock().unwrap().len(), 1);
    // the next day's, at the same hour
    *c.lock().unwrap() = nov2(4) + 24.0 * HOUR;
    h.tick().await;
    assert_eq!(dms.lock().unwrap().len(), 2);
    assert_eq!(
        dms.lock().unwrap()[1],
        canopy_core::digest::ranger_digest(
            "2 issues need you: #13 approval, #12 stalled; none merged yesterday"
        )
    );
}

#[tokio::test]
async fn kept_across_a_restart_the_next_hub_shows_the_line_and_does_not_write_it_again_that_day() {
    let t = T::new();
    t.kept(needy());
    let (c, now) = clock(nov2(3));
    let one = t.hub(stall_over(now.clone(), Over::default()));
    one.adopt().await;
    *c.lock().unwrap() = nov2(4);
    one.tick().await;
    one.detach();
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(t.path("triggers/digest.json")).unwrap())
            .unwrap();
    has(
        &saved,
        json!({ "digested": nov2(4), "digest": { "at": nov2(4), "text": LINE, "ids": ["e2", "e1"] } }),
    );
    let dms: Arc<StdMutex<Vec<String>>> = Arc::default();
    *c.lock().unwrap() = nov2(4) + 2.0 * HOUR;
    let two = t.hub(stall_over(
        now,
        Over {
            ranger: dms_over(&dms),
            ..Default::default()
        },
    ));
    two.adopt().await;
    two.tick().await;
    has(
        &two.info().await["digest"],
        json!({ "at": nov2(4), "text": LINE, "ids": ["e2", "e1"] }),
    );
    assert!(dms.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_day_with_nothing_to_say_writes_no_line_and_sends_nothing_a_dm_that_fails_keeps_the_line()
{
    let t = T::new();
    t.kept(json!([stall_event(json!({ "status": "review" }))]));
    let dms: Arc<StdMutex<Vec<String>>> = Arc::default();
    let (c, now) = clock(nov2(3));
    let quiet = t.hub(stall_over(
        now.clone(),
        Over {
            ranger: dms_over(&dms),
            ..Default::default()
        },
    ));
    quiet.adopt().await;
    *c.lock().unwrap() = nov2(4);
    quiet.tick().await;
    assert!(quiet.info().await.get("digest").is_none());
    assert!(dms.lock().unwrap().is_empty());
    quiet.detach();

    let _ = std::fs::remove_file(t.path("triggers/digest.json"));
    t.kept(needy());
    *c.lock().unwrap() = nov2(3);
    let failing = t.hub(stall_over(
        now,
        Over {
            ranger: Some(Arc::new(|_| fut(Err("no tailchan broker".into())))),
            ..Default::default()
        },
    ));
    failing.adopt().await;
    *c.lock().unwrap() = nov2(4);
    failing.tick().await;
    assert_eq!(failing.info().await["digest"]["text"], LINE);
}

#[tokio::test]
async fn a_backend_without_the_flows_lock_writes_no_line() {
    let t = T::new();
    t.kept(needy());
    let (_c, now) = clock(nov2(4) + HOUR);
    let h = t.hub(stall_over(now, Over::default()));
    h.tick().await;
    assert!(h.info().await.get("digest").is_none());
}

/* ---------- schedules.test.ts: schedule admission (FR-041) ---------- */

const WEEK: f64 = 7.0 * 86_400_000.0;

fn monday() -> f64 {
    at("2026-11-02T05:00:00Z")
}

fn shop_repo() -> Repo {
    Repo {
        group: "web".into(),
        source: "root".into(),
        ..shop()
    }
}

fn blog_repo() -> Repo {
    Repo {
        id: "web/blog".into(),
        name: "blog".into(),
        path: "/dev/web/blog".into(),
        ..shop_repo()
    }
}

/// `runFor(event)`: a working run on the event's own branch.
fn run_for(r: &Shared, event: &Value) -> Value {
    let n = rec(r).runs.len() + 1;
    let id = model::s(event, "id").unwrap_or("");
    json!({
        "id": format!("r{n}"), "repoId": event["repoId"], "status": "working",
        "branch": { "name": format!("run/{id}"), "target": "main", "base": "base", "dir": format!("/tmp/{id}"), "state": "working", "origin": format!("br-{id}"), "work": "w-test2345" },
    })
}

struct Sched {
    t: T,
    clock: Arc<StdMutex<f64>>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    started: Arc<StdMutex<Vec<Value>>>,
}

impl Sched {
    fn new() -> Sched {
        let t = T::new();
        let (clock, now) = clock(monday() - 86_400_000.0);
        let s = Sched {
            t,
            clock,
            now,
            started: Arc::default(),
        };
        s.rules(json!({}));
        s
    }

    fn rules(&self, extra: Value) {
        let rule = merge(
            json!({ "name": "spec-weekly", "source": "schedule", "cron": "0 5 * * 1", "repo": "*", "workflow": "spec-converge" }),
            extra,
        );
        self.t.write_rules(json!({ "rules": [rule] }));
    }

    fn set(&self, t: f64) {
        *self.clock.lock().unwrap() = t;
    }

    fn at(&self) -> f64 {
        *self.clock.lock().unwrap()
    }

    fn start_fn(&self) -> StartF {
        let (r, st) = (self.t.rec.clone(), self.started.clone());
        Arc::new(move |event, _, _, _| {
            st.lock().unwrap().push(event.clone());
            let run = run_for(&r, &event);
            rec(&r).runs.push(run.clone());
            fut(Ok(StartOutcome::Run(run)))
        })
    }

    fn hub(&self, o: Over) -> H {
        let r = self.t.rec.clone();
        self.t.hub(Over {
            env: o.env.clone().or_else(|| Some(vec![])),
            repos: Some(vec![shop_repo(), blog_repo()]),
            local: o
                .local
                .clone()
                .or_else(|| Some(vec![shop_repo(), blog_repo()])),
            problem: o
                .problem
                .clone()
                .or_else(|| Some(Arc::new(|_, _| fut(None)))),
            start: o.start.clone().or_else(|| Some(self.start_fn())),
            resume: Some(Arc::new(move |event, _| {
                fut(Ok(Resumed::Run(run_for(&r, &event))))
            })),
            now: Some(self.now.clone()),
            ..o
        })
    }

    fn started(&self) -> usize {
        self.started.lock().unwrap().len()
    }

    /// `endedEvents(at)`: last slot's events, merged, one per repo.
    fn ended_events(&self, at: f64) -> Value {
        let (rules, _) = model::parse_rules(Some(
            &json!({ "rules": [{ "name": "spec-weekly", "source": "schedule", "cron": "0 5 * * 1", "repo": "*", "workflow": "spec-converge" }] }).to_string(),
        ));
        let rule = &rules[0];
        let list: Vec<Value> = [shop_repo(), blog_repo()]
            .iter()
            .map(|repo| {
                let e = schedule_event(
                    rule,
                    repo,
                    &crate::tree::repo_key(&repo.path),
                    at,
                    at + 20_000.0,
                    "schedule",
                    &TimeZone::UTC,
                );
                merge(e, json!({ "status": "merged", "endedAt": at + 30_000.0 }))
            })
            .collect();
        json!(list)
    }
}

fn minute_of(e: &Value) -> String {
    key(e).split('@').nth(1).unwrap_or("").to_string()
}

#[tokio::test]
async fn first_observation_waits_for_the_next_slot_then_persists_one_event_per_repo_with_the_scheduled_minute()
 {
    let s = Sched::new();
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    assert!(h.list().is_empty());
    s.set(monday() + 20_000.0);
    h.pump().await;
    let mut got: Vec<Value> = h
        .list()
        .iter()
        .map(|e| {
            json!([
                e["repoId"],
                minute_of(e),
                e["status"],
                e["source"],
                e["service"],
                e["land"]
            ])
        })
        .collect();
    got.sort_by_key(|v| v.to_string());
    assert_eq!(
        got,
        vec![
            json!([
                "web/blog",
                "2026-11-02T05:00:00.000Z",
                "working",
                "schedule",
                "schedule",
                "queue"
            ]),
            json!([
                "web/shop",
                "2026-11-02T05:00:00.000Z",
                "working",
                "schedule",
                "schedule",
                "queue"
            ]),
        ]
    );
    s.set(s.at() + 70_000.0);
    h.pump().await;
    assert_eq!(s.started(), 2);
    let rule = h.info().await["rules"][0].clone();
    has(
        &rule,
        json!({ "next": monday() + WEEK, "lastFire": monday() + 20_000.0, "skips": [], "secretSet": true }),
    );
    assert!(rule.get("hook").is_none());
    h.idle().await;
    let disk: Value =
        serde_json::from_str(&std::fs::read_to_string(s.t.path("triggers/events.json")).unwrap())
            .unwrap();
    has(
        &disk,
        json!({ "events": [{ "service": "schedule" }, { "service": "schedule" }] }),
    );
}

#[tokio::test]
async fn a_late_tick_uses_the_missed_minute_rather_than_shifting_the_weekly_clock() {
    let s = Sched::new();
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 11.0 * 60_000.0);
    h.pump().await;
    let minutes: Vec<String> = h.list().iter().map(minute_of).collect();
    assert_eq!(
        minutes,
        vec!["2026-11-02T05:00:00.000Z", "2026-11-02T05:00:00.000Z"]
    );
    has(&h.info().await["rules"][0]["next"], json!(monday() + WEEK));
}

#[tokio::test]
async fn restart_catches_up_one_missed_slot_once_and_another_restart_does_not_repeat_it() {
    let s = Sched::new();
    s.t.kept(s.ended_events(monday()));
    s.set(monday() + WEEK + 2.0 * HOUR);
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    let now = s.at();
    let fresh: Vec<String> = h
        .list()
        .iter()
        .filter(|e| model::n(e, "firstAt") == Some(now))
        .map(minute_of)
        .collect();
    assert_eq!(
        fresh,
        vec!["2026-11-09T07:00:00.000Z", "2026-11-09T07:00:00.000Z"]
    );
    assert_eq!(h.list().len(), 4);
    h.detach();
    let next = s.hub(Over::default());
    next.adopt().await;
    next.idle().await;
    assert_eq!(next.list().len(), 4);
    assert_eq!(s.started(), 2);
}

#[tokio::test]
async fn restart_forgives_a_missed_hourly_slot_when_the_next_one_is_under_an_hour_away() {
    let s = Sched::new();
    s.rules(json!({ "cron": "0 * * * *" }));
    s.t.kept(s.ended_events(monday() - HOUR));
    s.set(monday() + 50.0 * 60_000.0);
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    assert_eq!(h.list().len(), 2);
    has(&h.info().await["rules"][0]["next"], json!(monday() + HOUR));
    s.set(monday() + HOUR + 5_000.0);
    h.pump().await;
    let now = s.at();
    assert_eq!(
        h.list()
            .iter()
            .filter(|e| model::n(e, "firstAt") == Some(now))
            .count(),
        2
    );
}

#[tokio::test]
async fn a_bad_workflow_in_one_wildcard_repo_skips_only_that_repo_and_consumes_the_slot() {
    let s = Sched::new();
    let h = s.hub(Over {
        problem: Some(Arc::new(|_, repo| {
            fut((repo.id == "web/shop").then(|| "shop requires manual mode".to_string()))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    h.pump().await;
    let repos: Vec<Value> = h.list().iter().map(|e| e["repoId"].clone()).collect();
    assert_eq!(repos, vec![json!("web/blog")]);
    has(
        &h.info().await["rules"][0]["skips"],
        json!([{ "repo": "shop", "why": "shop requires manual mode", "at": monday() }]),
    );
    s.set(s.at() + 70_000.0);
    h.pump().await;
    assert_eq!(
        h.info().await["rules"][0]["skips"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn an_all_invalid_fire_consumes_its_slot_without_events_or_repeated_skips() {
    let s = Sched::new();
    let h = s.hub(Over {
        problem: Some(Arc::new(|_, _| {
            fut(Some("unknown workflow: spec-converge".to_string()))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    h.pump().await;
    assert!(h.list().is_empty());
    assert_eq!(
        h.info().await["rules"][0]["skips"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    s.set(s.at() + 70_000.0);
    h.pump().await;
    assert_eq!(
        h.info().await["rules"][0]["skips"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    has(&h.info().await["rules"][0]["next"], json!(monday() + WEEK));
}

#[tokio::test]
async fn slot_cap_refusal_queues_events_and_a_later_pass_admits_them_without_duplication() {
    let s = Sched::new();
    let full = Arc::new(AtomicBool::new(true));
    let (f, admit) = (full.clone(), s.start_fn());
    let h = s.hub(Over {
        start: Some(Arc::new(move |e, r, v, p| {
            if f.load(Ordering::SeqCst) {
                return fut(Ok(StartOutcome::Busy("three branch runs going".into())));
            }
            admit(e, r, v, p)
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    h.pump().await;
    let got: Vec<Value> = h
        .list()
        .iter()
        .map(|e| json!([e["status"], e["reason"]]))
        .collect();
    assert_eq!(
        got,
        vec![
            json!(["queued", "three branch runs going"]),
            json!(["queued", "three branch runs going"])
        ]
    );
    full.store(false, Ordering::SeqCst);
    h.pump().await;
    let statuses: Vec<Value> = h.list().iter().map(|e| e["status"].clone()).collect();
    assert_eq!(statuses, vec![json!("working"), json!("working")]);
    assert_eq!(s.started(), 2);
}

#[tokio::test]
async fn a_rule_skips_its_own_live_repo_on_the_next_slot_and_does_not_repeat_that_skip_every_tick()
{
    let s = Sched::new();
    let h = s.hub(Over {
        local: Some(vec![shop_repo()]),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    h.pump().await;
    s.set(monday() + WEEK + 20_000.0);
    h.pump().await;
    assert_eq!(h.list().len(), 1);
    has(
        &h.info().await["rules"][0]["skips"],
        json!([{ "repo": "shop", "why": "last run still going", "at": monday() + WEEK }]),
    );
    s.set(s.at() + 60_000.0);
    h.pump().await;
    assert_eq!(
        h.info().await["rules"][0]["skips"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn the_card_keeps_only_the_newest_twenty_manual_skip_reasons() {
    let s = Sched::new();
    let h = s.hub(Over {
        problem: Some(Arc::new(|_, _| {
            fut(Some("manual workflow cannot run unattended".to_string()))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    for i in 0..23 {
        s.set(monday() + f64::from(i) * 60_000.0);
        h.fire("spec-weekly", "", Some("web/shop".into()))
            .await
            .unwrap();
    }
    let skips = h.info().await["rules"][0]["skips"].clone();
    assert_eq!(skips.as_array().unwrap().len(), 20);
    has(&skips[0]["at"], json!(monday() + 3.0 * 60_000.0));
    has(&skips[19]["at"], json!(monday() + 22.0 * 60_000.0));
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn manual_fire_supports_named_repos_ignores_wildcard_filters_for_that_repo_and_dedupes_the_minute_after_completion()
 {
    let s = Sched::new();
    s.rules(json!({ "only": ["spec-adopted"] }));
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 3.0 * HOUR + 15_000.0);
    let one = h
        .fire("spec-weekly", "", Some("web/shop".into()))
        .await
        .unwrap()
        .to_json();
    has(&one["kind"], json!("fired"));
    has(&one["skipped"], json!([]));
    assert_eq!(one["events"].as_array().unwrap().len(), 1);
    has(
        &one["events"][0],
        json!({ "repoId": "web/shop", "source": "manual", "service": "schedule", "status": "working" }),
    );
    let run = s.t.runs()[0].clone();
    h.on_run(&merge(
        run,
        json!({ "status": "failed", "error": "fixture ended" }),
    ));
    h.pump().await;
    let repeat = h
        .fire("spec-weekly", "", Some("/dev/web/shop".into()))
        .await
        .unwrap()
        .to_json();
    has(&repeat, json!({ "kind": "fired", "events": [] }));
    assert_eq!(repeat["skipped"].as_array().unwrap().len(), 1);
    has(&repeat["skipped"][0], json!({ "repo": "shop" }));
    assert_eq!(s.started(), 1);
    let all = h.fire("spec-weekly", "", None).await.unwrap().to_json();
    has(
        &all,
        json!({ "kind": "fired", "events": [], "skipped": [] }),
    );
    let err = h
        .fire("spec-weekly", "", Some("unknown".into()))
        .await
        .unwrap_err();
    assert!(err.message.contains("no repo unknown in the tree"));
}

#[tokio::test]
async fn manual_api_passes_repo_and_a_schedule_hook_never_accepts_a_delivery() {
    let s = Sched::new();
    let h = s.hub(Over::default());
    h.adopt().await;
    h.idle().await;
    let res = call(
        &h,
        "POST",
        "/api/triggers/fire",
        &[],
        &json!({ "rule": "spec-weekly", "repo": "web/blog" }).to_string(),
    )
    .await;
    assert_eq!(res.status, 201);
    let v = res.value();
    has(&v["kind"], json!("fired"));
    has(&v["events"][0], json!({ "repoId": "web/blog" }));
    assert_eq!(
        call(&h, "POST", "/api/hooks/schedule/spec-weekly", &[], "{}")
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn servers_without_the_flows_lock_compute_nothing_and_refuse_manual_firing() {
    let s = Sched::new();
    let h = s.hub(Over::default());
    s.set(monday() + 20_000.0);
    h.pump().await;
    assert!(h.list().is_empty());
    let err = h.fire("spec-weekly", "", None).await.unwrap_err();
    assert!(err.message.contains("does not hold the flows lock"));
}

#[tokio::test]
async fn detaching_during_workflow_validation_prevents_the_event_and_all_later_repo_starts() {
    let s = Sched::new();
    let delay = Arc::new(AtomicBool::new(false));
    let (reached, release) = (Arc::new(Notify::new()), gate());
    let (d, r, l) = (delay.clone(), reached.clone(), release.clone());
    let h = s.hub(Over {
        problem: Some(Arc::new(move |_, _| {
            let (d, r, l) = (d.clone(), r.clone(), l.clone());
            Box::pin(async move {
                if d.load(Ordering::SeqCst) {
                    r.notify_one();
                    pass(&l).await;
                }
                None
            })
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    delay.store(true, Ordering::SeqCst);
    let hub = h.hub.clone();
    let pass_ = tokio::spawn(async move { hub.pump().await });
    reached.notified().await;
    h.detach();
    release.add_permits(1000);
    pass_.await.unwrap();
    assert_eq!(s.started(), 0);
    assert!(h.list().is_empty());
}

#[tokio::test]
async fn concurrent_pumps_share_the_running_pass_and_the_start_guard_becomes_false_after_detach() {
    let s = Sched::new();
    let (tx, rx) = oneshot::channel::<Valid>();
    let tx = Arc::new(StdMutex::new(Some(tx)));
    let release = gate();
    let (l, st) = (release.clone(), s.started.clone());
    let h = s.hub(Over {
        start: Some(Arc::new(move |event, _, valid, _| {
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send(valid.clone());
            }
            let (l, st) = (l.clone(), st.clone());
            Box::pin(async move {
                pass(&l).await;
                if valid() {
                    st.lock().unwrap().push(event);
                }
                Ok(StartOutcome::Busy("fixture held".into()))
            })
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    let hub = h.hub.clone();
    let first_pass = tokio::spawn(async move { hub.pump().await });
    let valid = rx.await.unwrap();
    // a second pump waits for the pass going, rather than running its own
    let hub = h.hub.clone();
    let second = tokio::spawn(async move { hub.pump().await });
    turn().await;
    assert!(!second.is_finished());
    assert!(valid());
    h.detach();
    assert!(!valid());
    release.add_permits(1000);
    first_pass.await.unwrap();
    second.await.unwrap();
    assert_eq!(s.started(), 0);
    let statuses: Vec<Value> = h.list().iter().map(|e| e["status"].clone()).collect();
    assert_eq!(statuses, vec![json!("queued"), json!("queued")]);
}

#[tokio::test]
async fn an_admitted_run_keeps_its_setup_guard_until_the_attempt_ends_or_ownership_changes() {
    let s = Sched::new();
    let kept: Arc<StdMutex<Option<Valid>>> = Arc::default();
    let (k, r) = (kept.clone(), s.t.rec.clone());
    let h = s.hub(Over {
        start: Some(Arc::new(move |event, _, valid, _| {
            *k.lock().unwrap() = Some(valid);
            let run = run_for(&r, &event);
            rec(&r).runs.push(run.clone());
            fut(Ok(StartOutcome::Run(run)))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    h.fire("spec-weekly", "", Some("web/shop".into()))
        .await
        .unwrap();
    let valid = kept.lock().unwrap().clone().unwrap();
    assert!(valid());
    h.detach();
    assert!(!valid());
}

#[tokio::test]
async fn schedule_events_never_resolve_an_outside_issue_even_with_tokenenv_configured() {
    let s = Sched::new();
    s.rules(json!({ "tokenEnv": "CANOPY_TRIGGER_TEST_TOKEN" }));
    let resolved = Arc::new(AtomicBool::new(false));
    let r = resolved.clone();
    let h = s.hub(Over {
        env: Some(vec![("CANOPY_TRIGGER_TEST_TOKEN", "synthetic-token")]),
        resolve: Some(Arc::new(move |_, _| {
            r.store(true, Ordering::SeqCst);
            fut(Ok(()))
        })),
        ..Default::default()
    });
    h.adopt().await;
    h.idle().await;
    s.set(monday() + 20_000.0);
    h.pump().await;
    let event = first(&h);
    let branch = model::s(&event, "branch")
        .expect("schedule event has no branch")
        .to_string();
    let run =
        s.t.runs()
            .into_iter()
            .find(|x| x["id"] == event["runId"])
            .expect("schedule run");
    h.on_run(&ended(&run, "done", Some("ready")));
    let now = s.at();
    h.on_landing(
        &[json!({ "id": "notice", "entry": branch, "kind": "landed", "at": now + 1.0, "repoId": event["repoId"], "branch": "run/fixture", "note": "landed" })],
        &[],
    );
    h.idle().await;
    assert_eq!(h.get(&id(&event)).unwrap()["status"], "merged");
    assert!(!resolved.load(Ordering::SeqCst));
}
