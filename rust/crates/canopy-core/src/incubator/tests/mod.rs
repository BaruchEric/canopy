//! The tests of incubator.rs, named after those of incubator.test.ts, with
//! fakes for everything the incubator touches: the record files, the seed,
//! the flows, the vault, the ship and the seed source.
//!
//! A fake does what its TypeScript twin does when it is called, then gives
//! way once before it answers, as an awaited promise does.

use super::*;
use crate::seedsource::{PendingRework, RebuildKind};
use serde_json::json;
use std::cell::Cell as IdCell;

mod answers;
mod build;
mod clarify;
mod intake;
mod rebuilds;
mod retro;
mod stops;
mod vault;

pub(super) fn after<T: Send + 'static>(v: T) -> BoxFut<T> {
    Box::pin(async move {
        tokio::task::yield_now().await;
        v
    })
}

/// A fake's field: read and set from a test, and handed whole to another
/// world's fake (`share`) where a test of a restart gives the next server
/// the last one's files.
pub(super) struct Held<T>(Mutex<Arc<Mutex<T>>>);

impl<T> Held<T> {
    pub(super) fn new(v: T) -> Self {
        Self(Mutex::new(Arc::new(Mutex::new(v))))
    }
    fn cell(&self) -> Arc<Mutex<T>> {
        self.0.lock().unwrap().clone()
    }
    /// the value for one short look; never call the incubator or another
    /// `with` on the same field inside it
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let cell = self.cell();
        let mut g = cell.lock().unwrap();
        f(&mut g)
    }
    pub(super) fn set(&self, v: T) {
        self.with(|t| *t = v);
    }
    /// `self = other`: one object from now on
    pub(super) fn share(&self, other: &Held<T>) {
        let cell = other.cell();
        *self.0.lock().unwrap() = cell;
    }
}

impl<T: Clone> Held<T> {
    pub(super) fn get(&self) -> T {
        self.with(|t| t.clone())
    }
}

impl<T: Default> Default for Held<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/* ---------- the workflows ---------- */

pub(super) fn clarify_wf() -> Value {
    json!({
        "name": "clarify",
        "label": "clarify",
        "verb": "clarify",
        "blurb": "b",
        "when": "any",
        "expectsChange": false,
        "notePlaceholder": "",
        "noteRequired": false,
        "listed": false,
        "steps": [{ "name": "Clarify", "tools": ["Edit"], "turns": 40, "check": null, "gate": "continue", "body": "Clarify.", "retries": 0, "back": "Clarify", "evidence": [], "after": [], "when": ["always"], "mode": "auto" }],
        "budget": { "runs": 2, "hours": 0.34 },
        "source": "bundled",
        "file": "/clarify.md",
    })
}

/// `SCOUT`: clarify's one step under scout's name
pub(super) fn scout_wf() -> Value {
    let mut wf = clarify_wf();
    set(&mut wf, "name", "scout");
    set(&mut wf, "verb", "scout");
    set(&mut wf, "file", "/scout.md");
    wf
}

/// `stage()`: a stage's workflow with these steps, the last one under `gate`
pub(super) fn stage(name: &str, steps: &[&str], gate: &str) -> Value {
    let mut wf = clarify_wf();
    let one = wf["steps"][0].clone();
    let steps: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut step = one.clone();
            set(&mut step, "name", *n);
            set(
                &mut step,
                "gate",
                if i == steps.len() - 1 {
                    gate
                } else {
                    "continue"
                },
            );
            step
        })
        .collect();
    set(&mut wf, "name", name);
    set(&mut wf, "label", name);
    set(&mut wf, "verb", name);
    set(&mut wf, "file", format!("/{name}.md"));
    set(&mut wf, "steps", steps);
    wf
}

pub(super) fn scout_stage() -> Value {
    stage("scout", &["Research", "Eval"], "judge")
}

pub(super) fn build_stage() -> Value {
    stage("build-new", &["Scaffold", "Test", "Accept"], "judge")
}

/// `PICK`
pub(super) const PICK: &str = r#"{"kind":"new","host":"vercel","why":"nothing close exists"}"#;

/* ---------- the record files ---------- */

#[derive(Default)]
pub(super) struct FakeStore {
    /// each record by id, in the order first saved
    pub(super) records: Held<Map<String, Value>>,
    /// each sprout's input files, in the order written
    pub(super) inputs: Held<HashMap<String, InputFiles>>,
    pub(super) indexes: Held<HashMap<String, String>>,
    pub(super) dismissed: Held<Vec<String>>,
    /// a write whose name this says yes to fails, as a full disk would
    pub(super) fail_write: Held<Option<NameTest>>,
    pub(super) fail_index: Held<Option<String>>,
    /// every save fails with this while it is set
    pub(super) fail_save: Held<Option<String>>,
    pub(super) run_answers: Held<HashMap<String, Vec<Value>>>,
}

impl FakeStore {
    pub(super) fn record(&self, id: &str) -> Option<Value> {
        self.records.with(|r| r.get(id).cloned())
    }
    pub(super) fn input(&self, id: &str, name: &str) -> Option<Vec<u8>> {
        self.inputs.with(|m| {
            let files = m.get(id)?;
            files.iter().find(|f| f.0 == name).map(|f| f.1.clone())
        })
    }
    pub(super) fn input_text(&self, id: &str, name: &str) -> Option<String> {
        self.input(id, name)
            .map(|d| String::from_utf8_lossy(&d).into_owned())
    }
    pub(super) fn input_names(&self, id: &str) -> Vec<String> {
        self.inputs.with(|m| {
            m.get(id)
                .map(|fs| fs.iter().map(|f| f.0.clone()).collect())
                .unwrap_or_default()
        })
    }
    /// `inputs.set(id, new Map([[name, data]]))` and the like: one file put there
    pub(super) fn put_input(&self, id: &str, name: &str, data: &[u8]) {
        self.inputs.with(|m| {
            let files = m.entry(id.to_string()).or_default();
            files.retain(|f| f.0 != name);
            files.push((name.to_string(), data.to_vec()));
        });
    }
    pub(super) fn index(&self, id: &str) -> Option<String> {
        self.indexes.with(|m| m.get(id).cloned())
    }
}

impl IncubatorStore for FakeStore {
    fn list(&self) -> BoxFut<Result<Vec<Value>, String>> {
        after(Ok(self.records.with(|r| r.values().cloned().collect())))
    }
    fn save(&self, s: &Value) -> BoxFut<Result<(), String>> {
        if let Some(err) = self.fail_save.get() {
            return after(Err(err));
        }
        self.records.with(|r| r.insert(text(s, "id"), s.clone()));
        after(Ok(()))
    }
    fn write_input(&self, id: &str, name: &str, data: Vec<u8>) -> BoxFut<Result<(), String>> {
        // what the real store's exclusive write says of a name already taken
        if self.input(id, name).is_some() {
            return after(Err(format!("EEXIST: file already exists, open '{name}'")));
        }
        if self.fail_write.get().is_some_and(|fails| fails(name)) {
            return after(Err(format!("no space left writing {name}")));
        }
        self.put_input(id, name, &data);
        after(Ok(()))
    }
    fn remove_input(&self, id: &str, name: &str) -> BoxFut<Result<(), String>> {
        self.inputs.with(|m| {
            if let Some(files) = m.get_mut(id) {
                files.retain(|f| f.0 != name);
            }
        });
        after(Ok(()))
    }
    fn read_input(&self, id: &str, name: &str) -> BoxFut<Result<Vec<u8>, String>> {
        after(
            self.input(id, name)
                .ok_or_else(|| format!("no input {name}")),
        )
    }
    fn inputs_dir(&self, id: &str) -> String {
        format!("/config/incubator/{id}/inputs")
    }
    fn write_index(&self, id: &str, text: &str) -> BoxFut<Result<(), String>> {
        if let Some(err) = self.fail_index.get() {
            return after(Err(err));
        }
        self.indexes
            .with(|m| m.insert(id.to_string(), text.to_string()));
        after(Ok(()))
    }
    fn read_run_answers(&self, id: &str) -> BoxFut<Result<Vec<Value>, String>> {
        after(Ok(self
            .run_answers
            .with(|m| m.get(id).cloned().unwrap_or_default())))
    }
    fn write_run_answers(&self, id: &str, records: Vec<Value>) -> BoxFut<Result<(), String>> {
        self.run_answers.with(|m| m.insert(id.to_string(), records));
        after(Ok(()))
    }
    fn dismiss(&self, id: &str) -> BoxFut<Result<(), String>> {
        self.dismissed.with(|d| d.push(id.to_string()));
        self.records.with(|r| r.shift_remove(id));
        after(Ok(()))
    }
}

/* ---------- the seed ---------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Made {
    pub(super) path: String,
    pub(super) clone: Option<String>,
    pub(super) id: String,
}

pub(super) struct FakeSeeds {
    /// each seed's files by path: an object of the text by its name
    pub(super) files: Held<Map<String, Value>>,
    pub(super) made: Held<Vec<Made>>,
    /// each commit's seed path and message
    pub(super) commits: Held<Vec<(String, String)>>,
    pub(super) fail_make: Held<Option<String>>,
    /// what seed.rs says of a planted symlink
    pub(super) fail_commit: Held<Option<String>>,
    pub(super) fail_read: Held<HashSet<String>>,
    /// a write to one of these fails once, as a full disk would
    pub(super) fail_write_once: Held<HashSet<String>>,
    /// the seed's HEAD after each commit
    pub(super) head: Held<String>,
}

impl Default for FakeSeeds {
    fn default() -> Self {
        Self {
            files: Held::default(),
            made: Held::default(),
            commits: Held::default(),
            fail_make: Held::default(),
            fail_commit: Held::default(),
            fail_read: Held::default(),
            fail_write_once: Held::default(),
            head: Held::new("h1".into()),
        }
    }
}

impl FakeSeeds {
    /// a seed's file as it is now, with no refusal: what a test looks at
    pub(super) fn file(&self, path: &str, rel: &str) -> Option<String> {
        self.files
            .with(|m| m.get(path)?.get(rel)?.as_str().map(str::to_string))
    }
    /// `await w.seeds.write(path, rel, text)` as a test's own setup
    pub(super) fn put(&self, path: &str, rel: &str, text: &str) {
        self.files.with(|m| {
            let seed = m.entry(path.to_string()).or_insert_with(|| json!({}));
            set(seed, rel, text);
        });
    }
    pub(super) fn messages(&self) -> Vec<String> {
        self.commits
            .with(|c| c.iter().map(|x| x.1.clone()).collect())
    }
}

impl IncubatorSeeds for FakeSeeds {
    fn make(
        &self,
        path: &str,
        files: Vec<(String, String)>,
        clone: Option<String>,
        id: &str,
    ) -> BoxFut<Result<(), String>> {
        if let Some(err) = self.fail_make.get() {
            return after(Err(err));
        }
        let made = Made {
            path: path.to_string(),
            clone,
            id: id.to_string(),
        };
        self.made.with(|m| m.push(made));
        let seed: Map<String, Value> = files
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        self.files
            .with(|m| m.insert(path.to_string(), Value::Object(seed)));
        after(Ok(()))
    }
    fn read(&self, path: &str, rel: &str) -> BoxFut<Result<Option<String>, String>> {
        if self.fail_read.with(|f| f.contains(rel)) {
            return after(Err(format!("{rel} is a symlink")));
        }
        after(Ok(self.file(path, rel)))
    }
    fn write(&self, path: &str, rel: &str, text: &str) -> BoxFut<Result<(), String>> {
        if self.fail_write_once.with(|f| f.remove(rel)) {
            return after(Err(format!("no space left writing {rel}")));
        }
        self.put(path, rel, text);
        after(Ok(()))
    }
    fn remove(&self, path: &str, rel: &str) -> BoxFut<Result<(), String>> {
        self.files.with(|m| {
            if let Some(seed) = m.get_mut(path) {
                del(seed, rel);
            }
        });
        after(Ok(()))
    }
    fn commit(
        &self,
        path: &str,
        _rels: Vec<String>,
        message: &str,
    ) -> BoxFut<Result<Option<String>, String>> {
        if let Some(err) = self.fail_commit.get() {
            return after(Err(err));
        }
        self.commits
            .with(|c| c.push((path.to_string(), message.to_string())));
        after(Ok(Some(self.head.get())))
    }
    fn head_of(&self, _path: &str) -> BoxFut<Result<String, String>> {
        after(Ok(self.head.get()))
    }
    fn exists(&self, path: &str) -> bool {
        self.files.with(|m| m.contains_key(path))
    }
}

/* ---------- the flows ---------- */

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Started {
    pub(super) repo_id: String,
    pub(super) workflow: Value,
    pub(super) note: String,
}

type Listener = Arc<dyn Fn(&Value) + Send + Sync>;
/// a sprout's input files, in the order written
type InputFiles = Vec<(String, Vec<u8>)>;
type NameTest = fn(&str) -> bool;
type OnAsk = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub(super) struct FakeFlows {
    pub(super) flows: Held<Map<String, Value>>,
    pub(super) started: Held<Vec<Started>>,
    /// each resume's flow id and choice
    pub(super) resumed: Held<Vec<(String, String)>>,
    pub(super) listener: Held<Option<Listener>>,
    /// a flow that ends inside start, as the flows do when the runner
    /// fails (a missing harness): broadcast, then returned already ended
    pub(super) start_as: Held<Option<Value>>,
    /// resume says nothing, as the flows do when they run a waiting check again alone
    pub(super) quiet_resume: Held<bool>,
    n: Mutex<u64>,
}

impl FakeFlows {
    fn tell(&self, f: &Value) {
        if let Some(listener) = self.listener.get() {
            listener(f);
        }
    }
    pub(super) fn flow(&self, id: &str) -> Option<Value> {
        self.flows.with(|m| m.get(id).cloned())
    }
    fn patched(&self, id: &str, patch: &Value) -> Result<Value, String> {
        let mut f = self.flow(id).ok_or_else(|| format!("no flow {id}"))?;
        for (k, v) in patch.as_object().into_iter().flatten() {
            set(&mut f, k, v.clone());
        }
        self.flows.with(|m| m.insert(id.to_string(), f.clone()));
        Ok(f)
    }
    fn try_move(&self, id: &str, patch: Value) -> Result<Value, String> {
        let f = self.patched(id, &patch)?;
        self.tell(&f);
        Ok(f)
    }
    /// `move`: a flow moving on, as the flows broadcast it
    pub(super) fn mv(&self, id: &str, patch: Value) -> Value {
        self.try_move(id, patch).unwrap()
    }
}

impl IncubatorFlows for FakeFlows {
    fn start(&self, repo: Repo, workflow: Value, note: String) -> BoxFut<Result<Value, String>> {
        let n = {
            let mut n = self.n.lock().unwrap();
            *n += 1;
            *n
        };
        let id = format!("flow{n}");
        let steps: Vec<Value> = list_at(&workflow, "steps")
            .iter()
            .map(|s| json!({ "name": s["name"], "status": "running" }))
            .collect();
        let mut f = json!({
            "id": id,
            "repoId": repo.id,
            "workflow": workflow["name"],
            "verb": workflow["verb"],
            "note": note,
            "status": "working",
            "steps": steps,
            "current": 0,
            "startedAt": 0,
        });
        self.flows.with(|m| m.insert(id.clone(), f.clone()));
        let started = Started {
            repo_id: repo.id,
            workflow,
            note,
        };
        self.started.with(|s| s.push(started));
        self.tell(&f);
        if let Some(patch) = self.start_as.get() {
            // the same flow, moved on before start returns
            f = self.try_move(&id, patch).unwrap();
        }
        after(Ok(f))
    }
    fn get(&self, id: &str) -> Option<Value> {
        self.flow(id)
    }
    fn resume(&self, id: &str, choice: &str) -> Result<Value, String> {
        self.resumed
            .with(|r| r.push((id.to_string(), choice.to_string())));
        if self.quiet_resume.get() {
            return self.patched(id, &json!({ "status": "working" }));
        }
        self.try_move(id, json!({ "status": "working" }))
    }
    fn stop(&self, id: &str) -> Result<Value, String> {
        self.try_move(id, json!({ "status": "stopped" }))
    }
}

/* ---------- the vault ---------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PutCall {
    pub(super) path: String,
    pub(super) text: String,
    pub(super) rev: Option<String>,
    pub(super) owner: NoteOwner,
}

#[derive(Default)]
pub(super) struct FakeNotes {
    pub(super) puts: Held<Vec<PutCall>>,
    /// each line appended: its note's path and the line
    pub(super) lines: Held<Vec<(String, String)>>,
    pub(super) fail: Held<bool>,
    /// paths another project's note holds: a put there goes to its owner's other path
    pub(super) others: Held<HashSet<String>>,
    rev: Mutex<u64>,
}

impl NoteSink for FakeNotes {
    fn put(
        &self,
        path: String,
        text: String,
        rev: Option<String>,
        owner: NoteOwner,
    ) -> BoxFut<Result<NotePut, String>> {
        if self.fail.get() {
            return after(Err("gateway down".into()));
        }
        let at = if self.others.with(|o| o.contains(&path)) {
            owner.elsewhere.clone()
        } else {
            path
        };
        let call = PutCall {
            path: at.clone(),
            text,
            rev,
            owner,
        };
        self.puts.with(|p| p.push(call));
        let n = {
            let mut n = self.rev.lock().unwrap();
            *n += 1;
            *n
        };
        after(Ok(NotePut {
            rev: Some(n.to_string()),
            path: at,
        }))
    }
    fn append(&self, path: String, line: String, _head: String) -> BoxFut<Result<(), String>> {
        if self.fail.get() {
            return after(Err("gateway down".into()));
        }
        self.lines.with(|l| l.push((path, line)));
        after(Ok(()))
    }
}

/* ---------- the world ---------- */

/// Everything a world's incubator touches, each fake as the test sees it.
#[derive(Clone)]
pub(super) struct Parts {
    pub(super) store: Arc<FakeStore>,
    pub(super) seeds: Arc<FakeSeeds>,
    pub(super) flows: Arc<FakeFlows>,
    pub(super) notes: Arc<FakeNotes>,
    pub(super) changes: Arc<Held<Vec<Value>>>,
    pub(super) gone: Arc<Held<Vec<String>>>,
    pub(super) logs: Arc<Held<Vec<String>>>,
    pub(super) rescans: Arc<AtomicUsize>,
    pub(super) workflows: Arc<Held<HashMap<String, Value>>>,
    pub(super) repos: Arc<Held<HashSet<String>>>,
    pub(super) forgot: Arc<Held<Vec<String>>>,
    /// what the retro's record would hold, by sprout id
    pub(super) records: Arc<Held<HashMap<String, String>>>,
}

impl Parts {
    /// the fake rescan: counted, and the scan finds every seed that has been made
    pub(super) fn rescan(&self) {
        self.rescans.fetch_add(1, Ordering::SeqCst);
        let paths: Vec<String> = self.seeds.files.with(|m| m.keys().cloned().collect());
        self.repos
            .with(|r| r.extend(paths.iter().map(|p| p.replacen("/root/", "", 1))));
    }
}

struct FakeShare(Parts);

impl StageShare for FakeShare {
    fn inputs(&self, seeds: &str, sprout_id: &str, _from: &str) -> BoxFut<Result<String, String>> {
        after(Ok(format!("{seeds}/.shared/inputs/{sprout_id}")))
    }
    fn workspace(
        &self,
        seeds: &str,
        _root: &str,
        sprout_id: &str,
    ) -> BoxFut<Result<String, String>> {
        after(Ok(format!("{seeds}/.shared/workspace/{sprout_id}")))
    }
    fn record(&self, seeds: &str, sprout_id: &str, json: &str) -> BoxFut<Result<String, String>> {
        self.0
            .records
            .with(|r| r.insert(sprout_id.to_string(), json.to_string()));
        after(Ok(format!(
            "{seeds}/.shared/record/{sprout_id}/record.json"
        )))
    }
    fn forget(&self, _seeds: &str, sprout_id: &str) -> BoxFut<Result<(), String>> {
        self.0.forgot.with(|f| f.push(sprout_id.to_string()));
        after(Ok(()))
    }
}

pub(super) struct World {
    pub(super) inc: Incubator,
    parts: Parts,
}

impl Deref for World {
    type Target = Parts;
    fn deref(&self) -> &Parts {
        &self.parts
    }
}

impl World {
    /// `now(w, id)`: the sprout as the incubator holds it now
    pub(super) fn now(&self, id: &str) -> Value {
        self.inc.get(id).unwrap_or_else(|| panic!("no sprout {id}"))
    }
    pub(super) fn rescans(&self) -> usize {
        self.rescans.load(Ordering::SeqCst)
    }
}

thread_local! {
    /// `ids`: each test runs on a thread of its own, so each counts from one
    static IDS: IdCell<u64> = const { IdCell::new(0) };
}

pub(super) fn world() -> World {
    world_with(|_, _| {})
}

/// `world(extra)`: `extra` changes the deps before the incubator is made.
pub(super) fn world_with(extra: impl FnOnce(&mut IncubatorDeps, &Parts)) -> World {
    let parts = Parts {
        store: Arc::default(),
        seeds: Arc::default(),
        flows: Arc::default(),
        notes: Arc::default(),
        changes: Arc::default(),
        gone: Arc::default(),
        logs: Arc::default(),
        rescans: Arc::default(),
        workflows: Arc::new(Held::new(HashMap::from([(
            "clarify".to_string(),
            clarify_wf(),
        )]))),
        repos: Arc::default(),
        forgot: Arc::default(),
        records: Arc::default(),
    };
    let (wf, scan, known) = (parts.clone(), parts.clone(), parts.clone());
    let (changes, gone, logs) = (
        parts.changes.clone(),
        parts.gone.clone(),
        parts.logs.clone(),
    );
    let mut deps = IncubatorDeps {
        root: "/root".into(),
        share: Arc::new(FakeShare(parts.clone())),
        store: parts.store.clone(),
        seeds: parts.seeds.clone(),
        flows: parts.flows.clone(),
        workflow: Arc::new(move |name| after(Ok(wf.workflows.with(|m| m.get(&name).cloned())))),
        rescan: Arc::new(move || {
            scan.rescan();
            after(Ok(()))
        }),
        repo: Arc::new(move |id| {
            let repo = known.repos.with(|r| r.contains(&id)).then(|| Repo {
                name: id.clone(),
                path: format!("/root/{id}"),
                group: String::new(),
                source: "root".into(),
                id,
                ..Repo::default()
            });
            Box::pin(std::future::ready(repo))
        }),
        transcribe: None,
        notes: Some(parts.notes.clone()),
        ship: None,
        source: None,
        advice: None,
        on_change: Arc::new(move |s| changes.with(|c| c.push(s.clone()))),
        on_gone: Arc::new(move |id| gone.with(|g| g.push(id.to_string()))),
        autostart: true,
        isolation: None,
        fail_hint: None,
        shell: false,
        on_waiting: None,
        now: Arc::new(|| 1_000.0),
        new_id: Arc::new(|| {
            IDS.with(|ids| {
                ids.set(ids.get() + 1);
                format!("sp_{:012}", ids.get())
            })
        }),
        log: Arc::new(move |line| logs.with(|l| l.push(line.to_string()))),
    };
    extra(&mut deps, &parts);
    let inc = Incubator::new(deps);
    let told = inc.clone();
    parts
        .flows
        .listener
        .set(Some(Arc::new(move |f| told.on_flow(f))));
    World { inc, parts }
}

/// `intake()`: nothing given, through the sheet; a test fills in the rest
pub(super) fn intake() -> Intake {
    Intake {
        via: "sheet".into(),
        ..Intake::default()
    }
}

pub(super) fn text_intake(text: &str) -> Intake {
    Intake {
        text: text.into(),
        ..intake()
    }
}

/// `audio(label)`
pub(super) fn audio(label: &str) -> IntakeFile {
    IntakeFile {
        label: label.into(),
        media_type: "audio/webm;codecs=opus".into(),
        data: vec![1, 2, 3],
    }
}

/// a clock a test moves: `now: () => t`
#[derive(Clone)]
pub(super) struct Clock(Arc<Mutex<f64>>);

impl Clock {
    pub(super) fn at(t: f64) -> Self {
        Self(Arc::new(Mutex::new(t)))
    }
    pub(super) fn set(&self, t: f64) {
        *self.0.lock().unwrap() = t;
    }
    pub(super) fn get(&self) -> f64 {
        *self.0.lock().unwrap()
    }
    /// the `now` dep that reads this clock
    pub(super) fn dep(&self) -> Arc<dyn Fn() -> f64 + Send + Sync> {
        let me = self.clone();
        Arc::new(move || me.get())
    }
}

/// `end()`: the stage's files written, its flow moved on (to done unless a
/// patch says else), and the sprout once all has settled
pub(super) async fn end(w: &World, id: &str, files: &[(&str, &str)], patch: Value) -> Value {
    let s = w.now(id);
    for (rel, text) in files {
        w.seeds.put(&text_of(&s, "seedPath"), rel, text);
    }
    let flow = last_flow(&s)
        .map(|f| text_of(f.1, "flowId"))
        .unwrap_or_default();
    w.flows.mv(&flow, patch);
    w.inc.idle().await;
    w.now(id)
}

/// `end()` with its default patch
pub(super) async fn end_done(w: &World, id: &str, files: &[(&str, &str)]) -> Value {
    end(w, id, files, json!({ "status": "done" })).await
}

/// a string field, or ""
pub(super) fn text_of(v: &Value, k: &str) -> String {
    text(v, k)
}

/* ---------- the ship ---------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BundleMade {
    pub(super) file: String,
    pub(super) head: String,
    pub(super) done: bool,
}

pub(super) struct ShipState {
    pub(super) calls: Held<Vec<String>>,
    pub(super) ready_as: Held<Option<String>>,
    pub(super) fail_deploy: Held<Option<String>>,
    pub(super) fail_project: Held<Option<String>>,
    /// a deploy waits for `release` while this is set
    pub(super) hold: Held<bool>,
    held: Mutex<VecDeque<tokio::sync::oneshot::Sender<()>>>,
    /// a make that fails once its name is asked for and the thing is made,
    /// as a command that times out with its work done
    pub(super) cut_repo: Held<Option<String>>,
    pub(super) cut_project: Held<Option<String>>,
    /// told each name once it is asked for, before the make
    pub(super) on_ask: Held<Option<OnAsk>>,
    /// every repo and project made, a second one included
    pub(super) made: Held<Vec<String>>,
    /// the HEAD each bundle names, and every bundle made and let go
    pub(super) head: Held<String>,
    pub(super) bundles: Held<Vec<BundleMade>>,
    pub(super) shipped_from: Held<Vec<String>>,
    pub(super) fail_firebase: Held<Option<String>>,
    /// what a review flags
    pub(super) flagged: Held<Vec<String>>,
    pub(super) fail_branch: Held<Option<String>>,
}

/// `FakeShip`. A clone is the same ship.
#[derive(Clone)]
pub(super) struct FakeShip(Arc<ShipState>);

impl Deref for FakeShip {
    type Target = ShipState;
    fn deref(&self) -> &ShipState {
        &self.0
    }
}

impl FakeShip {
    pub(super) fn new() -> Self {
        Self(Arc::new(ShipState {
            calls: Held::default(),
            ready_as: Held::default(),
            fail_deploy: Held::default(),
            fail_project: Held::default(),
            hold: Held::default(),
            held: Mutex::default(),
            cut_repo: Held::default(),
            cut_project: Held::default(),
            on_ask: Held::default(),
            made: Held::default(),
            head: Held::new("h1".into()),
            bundles: Held::default(),
            shipped_from: Held::default(),
            fail_firebase: Held::default(),
            flagged: Held::default(),
            fail_branch: Held::default(),
        }))
    }
    /// the `ship` dep that is this ship
    pub(super) fn dep(&self) -> Option<Arc<dyn IncubatorShip>> {
        Some(Arc::new(self.clone()))
    }
    pub(super) fn release(&self) {
        self.hold.set(false);
        let held: Vec<_> = self.held.lock().unwrap().drain(..).collect();
        for go in held {
            let _ = go.send(());
        }
    }
    /// lets the oldest held deploy go, keeping the rest held
    pub(super) fn release_one(&self) {
        let go = self.held.lock().unwrap().pop_front();
        if let Some(go) = go {
            let _ = go.send(());
        }
    }
    fn call(&self, line: String) {
        self.calls.with(|c| c.push(line));
    }
    fn is_made(&self, name: &str) -> bool {
        self.made.with(|m| m.iter().any(|x| x == name))
    }
    /// as the real shipper: a name an earlier try asked for is taken up, any
    /// other is asked for and then made
    fn named(
        &self,
        name: String,
        cut: Option<String>,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>> {
        if let Some(asked) = claim.asked.clone().filter(|a| self.is_made(a)) {
            return after(Ok(asked));
        }
        let me = self.clone();
        let ask = (claim.ask)(name.clone());
        Box::pin(async move {
            ask.await?;
            if let Some(told) = me.on_ask.get() {
                told(&name);
            }
            me.made.with(|m| m.push(name.clone()));
            match cut {
                Some(cut) => Err(cut),
                None => Ok(name),
            }
        })
    }
}

impl IncubatorShip for FakeShip {
    fn ready(&self, _host: &str) -> Option<String> {
        self.ready_as.get()
    }
    fn create_repo(
        &self,
        slug: String,
        _title: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>> {
        self.call(format!("create {slug}"));
        // a repo already there under the name and not canopy's sends the real shipper to the next name
        let name = if self.is_made(&format!("eric/{slug}")) {
            format!("eric/{slug}-2")
        } else {
            format!("eric/{slug}")
        };
        self.named(name, self.cut_repo.get(), claim)
    }
    fn project(
        &self,
        slug: String,
        _seed_path: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>> {
        self.call(format!("project {slug}"));
        if let Some(err) = self.fail_project.get() {
            return after(Err(err));
        }
        let name = if self.is_made(&slug) {
            format!("{slug}-2")
        } else {
            slug
        };
        self.named(name, self.cut_project.get(), claim)
    }
    fn bundle(&self, _seed_path: String) -> BoxFut<Result<Arc<dyn ShipLoad>, String>> {
        let at = self.bundles.with(|b| b.len());
        let made = BundleMade {
            file: format!("/scratch/{at}.bundle"),
            head: self.head.get(),
            done: false,
        };
        self.bundles.with(|b| b.push(made.clone()));
        let load: Arc<dyn ShipLoad> = Arc::new(FakeLoad {
            ship: self.clone(),
            at,
            file: made.file,
            head: made.head,
        });
        after(Ok(load))
    }
    fn firebase_project(&self, id: String) -> BoxFut<Result<(), String>> {
        self.call(format!("firebase project {id}"));
        after(self.fail_firebase.get().map_or(Ok(()), Err))
    }
    fn firebase_database(&self, project: String) -> BoxFut<Result<(), String>> {
        self.call(format!("firebase database {project}"));
        after(Ok(()))
    }
    fn firebase_app(&self, project: String, name: String) -> BoxFut<Result<String, String>> {
        self.call(format!("firebase app {project} {name}"));
        after(Ok("1:2:web:3".into()))
    }
    fn firebase_env(
        &self,
        project: String,
        app: String,
        vercel_project: String,
    ) -> BoxFut<Result<(), String>> {
        self.call(format!("firebase env {project} {app} {vercel_project}"));
        after(Ok(()))
    }
}

/// one bundle of the fake ship
struct FakeLoad {
    ship: FakeShip,
    at: usize,
    file: String,
    head: String,
}

impl FakeLoad {
    fn refusal(&self, to: &BranchPush) -> Option<String> {
        let push_ref = format!("refs/heads/new/{}", to.slug);
        crate::sprout::branch_push_refusal(&to.remote, &push_ref, &to.want, &to.slug)
    }
}

impl ShipLoad for FakeLoad {
    fn head(&self) -> String {
        self.head.clone()
    }
    fn push(&self, repo: String) -> BoxFut<Result<(), String>> {
        self.ship.shipped_from.with(|s| s.push(self.file.clone()));
        self.ship.call(format!("push {repo}"));
        after(Ok(()))
    }
    fn firebase_deploy(&self, project: String) -> BoxFut<Result<(), String>> {
        self.ship.shipped_from.with(|s| s.push(self.file.clone()));
        self.ship.call(format!("firebase deploy {project}"));
        after(Ok(()))
    }
    fn deploy(&self, project: String) -> BoxFut<Result<String, String>> {
        self.ship.shipped_from.with(|s| s.push(self.file.clone()));
        self.ship.call(format!("deploy {project}"));
        let wait = self.ship.hold.get().then(|| {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            self.ship.held.lock().unwrap().push_back(tx);
            rx
        });
        let ship = self.ship.clone();
        Box::pin(async move {
            match wait {
                Some(rx) => {
                    let _ = rx.await;
                }
                None => tokio::task::yield_now().await,
            }
            match ship.fail_deploy.get() {
                Some(err) => Err(err),
                None => Ok(format!("https://{project}.vercel.app")),
            }
        })
    }
    fn branch_review(&self, to: BranchPush) -> BoxFut<Result<Value, String>> {
        self.ship
            .call(format!("review {} {} {}", to.want, to.slug, to.base));
        if let Some(err) = self.ship.fail_branch.get() {
            return after(Err(err));
        }
        if let Some(refused) = self.refusal(&to) {
            return after(Err(refused));
        }
        after(Ok(json!({
            "head": self.head,
            "base": to.base,
            "remote": to.want,
            "branch": format!("new/{}", to.slug),
            "commits": [{ "sha": self.head, "subject": "the work" }],
            "moreCommits": 0,
            "files": [{ "path": "src/a.ts", "added": 3, "removed": 1 }],
            "moreFiles": 0,
            "flagged": self.ship.flagged.get(),
        })))
    }
    fn push_branch(&self, to: BranchPush) -> BoxFut<Result<String, String>> {
        if to.head != self.head {
            return after(Err("pushed a head that was not approved".into()));
        }
        self.ship.shipped_from.with(|s| s.push(self.file.clone()));
        self.ship
            .call(format!("branch {} {} {}", to.remote, to.slug, to.base));
        if let Some(err) = self.ship.fail_branch.get() {
            return after(Err(err));
        }
        // the real shipper's first check, so a test sees which remotes it was handed
        if let Some(refused) = self.refusal(&to) {
            return after(Err(refused));
        }
        after(Ok(format!(
            "https://github.com/eric/clms/tree/new/{}",
            to.slug
        )))
    }
    fn done(&self) -> BoxFut<Result<(), String>> {
        self.ship.bundles.with(|b| b[self.at].done = true);
        after(Ok(()))
    }
}

/* ---------- the seed source ---------- */

pub(super) struct SourceState {
    pub(super) calls: Held<Vec<String>>,
    pub(super) license: Held<Option<String>>,
    pub(super) refuse_target: Held<Option<String>>,
    pub(super) fail_rebuild: Held<Option<String>>,
    pub(super) remote: Held<String>,
    /// the record as the swap found it, and a failure right after the swap
    pub(super) pendings: Held<Vec<Option<PendingRework>>>,
    pub(super) records: Held<Vec<Option<Value>>>,
    pub(super) fail_after_swap: Held<Option<String>>,
    pub(super) store: Held<Option<Arc<FakeStore>>>,
}

/// `FakeSource`. A clone is the same source.
#[derive(Clone)]
pub(super) struct FakeSource(Arc<SourceState>);

impl Deref for FakeSource {
    type Target = SourceState;
    fn deref(&self) -> &SourceState {
        &self.0
    }
}

impl FakeSource {
    pub(super) fn new() -> Self {
        Self(Arc::new(SourceState {
            calls: Held::default(),
            license: Held::new(Some("MIT".into())),
            refuse_target: Held::default(),
            fail_rebuild: Held::default(),
            remote: Held::new("https://github.com/eric/clms.git".into()),
            pendings: Held::default(),
            records: Held::default(),
            fail_after_swap: Held::default(),
            store: Held::default(),
        }))
    }
    /// the `source` dep that is this source
    pub(super) fn dep(&self) -> Option<Arc<dyn IncubatorSource>> {
        Some(Arc::new(self.clone()))
    }
}

impl IncubatorSource for FakeSource {
    fn extend_target(&self, target: String) -> BoxFut<Result<ExtendTarget, String>> {
        self.calls.with(|c| c.push(format!("target {target}")));
        if let Some(err) = self.refuse_target.get() {
            return after(Err(err));
        }
        after(Ok(ExtendTarget {
            repo_id: "web-apps/clms".into(),
            remote: self.remote.get(),
            owner: "eric".into(),
            name: "clms".into(),
        }))
    }
    fn upstream_license(&self, url: String) -> BoxFut<Result<Option<String>, String>> {
        self.calls.with(|c| c.push(format!("license {url}")));
        after(Ok(self.license.get()))
    }
    fn rebuild(&self, spec: RebuildSpec) -> BoxFut<Result<SproutWork, String>> {
        let kind = match spec.kind {
            RebuildKind::Renovate => "renovate",
            RebuildKind::Extend => "extend",
        };
        self.calls
            .with(|c| c.push(format!("rebuild {kind} {}", spec.from)));
        self.pendings.with(|p| p.push(spec.pending.clone()));
        if let Some(err) = self.fail_rebuild.get() {
            return after(Err(err));
        }
        let work = match spec.kind {
            RebuildKind::Renovate => SproutWork::Renovate {
                from: spec.from.clone(),
                base: "b0".into(),
                at: 5,
            },
            RebuildKind::Extend => SproutWork::Extend {
                from: spec.from.clone(),
                base: "b0".into(),
                target: spec.target.clone().unwrap_or_default(),
                remote: spec.from.clone(),
                branch: format!("new/{}", spec.slug),
                at: 5,
            },
        };
        if let Some(pending) = spec.pending {
            return after(Ok(pending.work));
        }
        let me = self.clone();
        Box::pin(async move {
            if let Some(swapping) = &spec.swapping {
                let pending = PendingRework {
                    work: work.clone(),
                    head: "rebuilt".into(),
                };
                swapping(pending).await?;
            }
            let record = match me.store.get() {
                Some(store) => store.list().await?.into_iter().next(),
                None => None,
            };
            me.records.with(|r| r.push(record));
            match me.fail_after_swap.get() {
                Some(err) => Err(err),
                None => Ok(work),
            }
        })
    }
}
