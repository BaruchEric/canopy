//! The incubator's real dependencies, fitted to its traits. In TypeScript
//! the server hands the objects themselves to `new Incubator` (the `store`,
//! `seeds`, `notes`, `ship`, `source` and `advice` of `src/server/index.ts`),
//! since an object with the right methods is the interface. Here each real
//! object gets a wrapper that holds it in an `Arc`, so a trait method can
//! answer a future that outlives the call. A wrapper adds nothing of its
//! own: it passes the arguments on, and an error crosses as its message,
//! what `err.message` is in TypeScript.
//!
//! Three places need a word more than a pass-through:
//!
//! - `FilesStore::save` queues the write inside the trait method, before
//!   any future is polled, so the record is the one at the call and two
//!   saves land in the order they were called.
//! - A file JavaScript parses and serde cannot hold (`Unheld`) has no
//!   TypeScript counterpart. It crosses as an error that says so.
//! - A bundle is one `ShipBundle` whose `done` takes it by value, so
//!   `BundleLoad` keeps it behind a lock: the ship's calls read it, and
//!   `done` takes it out once.

use super::{
    AdviceSink, BoxFut, IncubatorSeeds, IncubatorShip, IncubatorSource, IncubatorStore, NoteSink,
    ShipLoad,
};
use crate::improvements::AdviceFiles;
use crate::retro::{Advice, KnownAdvice};
use crate::seed::SeedOps;
use crate::seedsource::{ExtendTarget, RebuildSpec, SeedSource, SproutWork};
use crate::shipper::{BranchPush, NameClaim, ShipBundle, ShipSource, Shipper};
use crate::sprout::{SproutFiles, is_sprout_id};
use crate::vault::{NoteOwner, NotePut, VaultNotes};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Blocking file work, off the async threads. A task that cannot be joined
/// (it panicked) is an error with the join's own words.
async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// What `Unheld` says in words. JavaScript reads such a file, so the
/// TypeScript store has no error here to copy.
fn unheld(what: &str) -> String {
    format!(
        "{what} holds JSON that JavaScript reads and this Rust port cannot: a lone surrogate escape, a number past a double, or nesting past 128 levels"
    )
}

/* ---------- the record files ---------- */

/// `SproutFiles` as the incubator's `IncubatorStore`.
pub struct FilesStore(pub Arc<SproutFiles>);

impl IncubatorStore for FilesStore {
    fn list(&self) -> BoxFut<Result<Vec<Value>, String>> {
        let files = Arc::clone(&self.0);
        Box::pin(blocking(move || {
            files
                .list()
                .map_err(|_| unheld("a sprout.json in the incubator's folder"))
        }))
    }

    fn save(&self, s: &Value) -> BoxFut<Result<(), String>> {
        // Queued here, at the call: `SproutFiles::save` serializes the
        // record now and the future only waits for the write to land.
        Box::pin(self.0.save(s))
    }

    /// A name already taken fails with `EEXIST: file already exists, open
    /// '<path>'`: the store opens the file with `create_new` and words the
    /// error through `fserr::bun_message`, as Bun words its `wx` write.
    fn write_input(&self, id: &str, name: &str, data: Vec<u8>) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let (id, name) = (id.to_string(), name.to_string());
        Box::pin(blocking(move || files.write_input(&id, &name, &data)))
    }

    fn remove_input(&self, id: &str, name: &str) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let (id, name) = (id.to_string(), name.to_string());
        Box::pin(blocking(move || files.remove_input(&id, &name)))
    }

    fn read_input(&self, id: &str, name: &str) -> BoxFut<Result<Vec<u8>, String>> {
        let files = Arc::clone(&self.0);
        let (id, name) = (id.to_string(), name.to_string());
        Box::pin(blocking(move || files.read_input(&id, &name)))
    }

    /// The path, or "" for an id the store refuses, where the TypeScript
    /// throws: the trait has no error to answer with.
    fn inputs_dir(&self, id: &str) -> String {
        self.0.inputs_dir(id).unwrap_or_default()
    }

    fn write_index(&self, id: &str, text: &str) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let (id, text) = (id.to_string(), text.to_string());
        Box::pin(blocking(move || files.write_index(&id, &text)))
    }

    fn read_run_answers(&self, id: &str) -> BoxFut<Result<Vec<Value>, String>> {
        let files = Arc::clone(&self.0);
        let id = id.to_string();
        Box::pin(blocking(move || {
            // `SproutFiles::read_run_answers` answers `Unheld` for an id
            // that is not a sprout's too, where the TypeScript throws these
            // words, so the id is checked here first.
            if !is_sprout_id(&id) {
                return Err(format!("not a sprout id: {id}"));
            }
            files
                .read_run_answers(&id)
                .map_err(|_| unheld(&format!("{id}'s run-answers.json")))
        }))
    }

    fn write_run_answers(&self, id: &str, records: Vec<Value>) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let id = id.to_string();
        Box::pin(blocking(move || files.write_run_answers(&id, &records)))
    }

    fn dismiss(&self, id: &str) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let id = id.to_string();
        Box::pin(blocking(move || files.dismiss(&id)))
    }
}

/* ---------- the seed ---------- */

/// `seedOps()`'s object as the incubator's `IncubatorSeeds`.
pub struct RealSeeds(pub Arc<SeedOps>);

impl IncubatorSeeds for RealSeeds {
    fn make(
        &self,
        path: &str,
        files: Vec<(String, String)>,
        clone: Option<String>,
        id: &str,
    ) -> BoxFut<Result<(), String>> {
        let ops = Arc::clone(&self.0);
        let (path, id) = (path.to_string(), id.to_string());
        Box::pin(async move {
            // `if (clone && ...)` in makeSeed: an empty url is no clone
            let clone = clone.as_deref().filter(|url| !url.is_empty());
            ops.make(&path, &files, clone, &id).await
        })
    }

    fn read(&self, path: &str, rel: &str) -> BoxFut<Result<Option<String>, String>> {
        let ops = Arc::clone(&self.0);
        let (path, rel) = (path.to_string(), rel.to_string());
        Box::pin(async move { ops.read(&path, &rel).await })
    }

    fn write(&self, path: &str, rel: &str, text: &str) -> BoxFut<Result<(), String>> {
        let ops = Arc::clone(&self.0);
        let (path, rel, text) = (path.to_string(), rel.to_string(), text.to_string());
        Box::pin(async move { ops.write(&path, &rel, &text).await })
    }

    fn remove(&self, path: &str, rel: &str) -> BoxFut<Result<(), String>> {
        let ops = Arc::clone(&self.0);
        let (path, rel) = (path.to_string(), rel.to_string());
        Box::pin(async move { ops.remove(&path, &rel).await })
    }

    /// Always the seed's HEAD: `seedOps().commit` answers it whether or
    /// not anything was staged, and throws when the seed has no commit.
    /// The `undefined` of the TypeScript interface is a fake's answer, and
    /// `commitFiles` on an extend, never the real object's.
    fn commit(
        &self,
        path: &str,
        rels: Vec<String>,
        message: &str,
    ) -> BoxFut<Result<Option<String>, String>> {
        let ops = Arc::clone(&self.0);
        let (path, message) = (path.to_string(), message.to_string());
        Box::pin(async move { ops.commit(&path, &rels, &message).await.map(Some) })
    }

    fn head_of(&self, path: &str) -> BoxFut<Result<String, String>> {
        let ops = Arc::clone(&self.0);
        let path = path.to_string();
        Box::pin(async move { ops.head_of(&path).await })
    }

    fn exists(&self, path: &str) -> bool {
        self.0.exists(path)
    }
}

/* ---------- the vault ---------- */

/// `VaultNotes` as the incubator's `NoteSink`. A `VaultError` crosses as
/// its message; its status is not read by the incubator.
pub struct RealNotes(pub Arc<VaultNotes>);

impl NoteSink for RealNotes {
    fn put(
        &self,
        path: String,
        text: String,
        rev: Option<String>,
        owner: NoteOwner,
    ) -> BoxFut<Result<NotePut, String>> {
        let notes = Arc::clone(&self.0);
        Box::pin(async move {
            notes
                .put(&path, &text, rev.as_deref(), &owner)
                .await
                .map_err(|e| e.message)
        })
    }

    fn append(&self, path: String, line: String, head: String) -> BoxFut<Result<(), String>> {
        let notes = Arc::clone(&self.0);
        Box::pin(async move {
            notes
                .append(&path, &line, &head)
                .await
                .map_err(|e| e.message)
        })
    }
}

/* ---------- the improvements list ---------- */

/// `AdviceFiles` as the incubator's `AdviceSink`.
pub struct RealAdvice(pub Arc<AdviceFiles>);

impl AdviceSink for RealAdvice {
    fn known(&self) -> BoxFut<Result<Vec<KnownAdvice>, String>> {
        let files = Arc::clone(&self.0);
        Box::pin(async move { Ok(files.known().await) })
    }

    fn fold(&self, advice: Vec<Advice>, id: &str, title: &str) -> BoxFut<Result<(), String>> {
        let files = Arc::clone(&self.0);
        let (id, title) = (id.to_string(), title.to_string());
        Box::pin(async move { files.fold(&advice, &id, &title).await })
    }
}

/* ---------- the deploy ---------- */

/// `shipper()`'s object as the incubator's `IncubatorShip`.
pub struct RealShip(pub Arc<Shipper>);

impl IncubatorShip for RealShip {
    fn ready(&self, host: &str) -> Option<String> {
        self.0.ready(host)
    }

    fn create_repo(
        &self,
        slug: String,
        title: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.create_repo(&slug, &title, Some(&claim)).await })
    }

    fn project(
        &self,
        slug: String,
        seed_path: String,
        claim: NameClaim,
    ) -> BoxFut<Result<String, String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.project(&slug, &seed_path, Some(&claim)).await })
    }

    fn bundle(&self, seed_path: String) -> BoxFut<Result<Arc<dyn ShipLoad>, String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move {
            let bundle = ship.bundle(&seed_path).await?;
            let load: Arc<dyn ShipLoad> = Arc::new(BundleLoad {
                ship,
                head: bundle.head.clone(),
                bundle: Arc::new(RwLock::new(Some(bundle))),
            });
            Ok(load)
        })
    }

    fn firebase_project(&self, id: String) -> BoxFut<Result<(), String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.firebase_project(&id).await })
    }

    fn firebase_database(&self, project: String) -> BoxFut<Result<(), String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.firebase_database(&project).await })
    }

    fn firebase_app(&self, project: String, name: String) -> BoxFut<Result<String, String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.firebase_app(&project, &name).await })
    }

    fn firebase_env(
        &self,
        project: String,
        app: String,
        vercel_project: String,
    ) -> BoxFut<Result<(), String>> {
        let ship = Arc::clone(&self.0);
        Box::pin(async move { ship.firebase_env(&project, &app, &vercel_project).await })
    }
}

/// One `ShipBundle` and the shipper that made it: what `ship.push(bundle,
/// repo)` and the calls like it are in TypeScript, with the bundle already
/// in hand.
///
/// The bundle sits behind an async lock, since a std guard cannot be held
/// across a call's awaits. Each call reads it for as long as it runs, so
/// two calls on one bundle are not held up by each other. `done` takes the
/// bundle out, waiting for a call still running where the TypeScript would
/// remove the folder under it. The incubator only calls `done` after its
/// last call has answered, so the two never meet.
struct BundleLoad {
    ship: Arc<Shipper>,
    /// a plain field in TypeScript, read after `done` too
    head: String,
    /// None once `done` has taken it
    bundle: Arc<RwLock<Option<ShipBundle>>>,
}

/// What a call after `done` answers. The TypeScript would run git on a
/// bundle file that is gone and answer git's words for it. A `ShipBundle`
/// cannot be made again here, and the incubator calls nothing after `done`.
fn bundle_gone() -> String {
    "the seed's bundle was removed already".to_string()
}

impl ShipLoad for BundleLoad {
    fn head(&self) -> String {
        self.head.clone()
    }

    fn push(&self, repo: String) -> BoxFut<Result<(), String>> {
        let (ship, slot) = (Arc::clone(&self.ship), Arc::clone(&self.bundle));
        Box::pin(async move {
            let held = slot.read().await;
            let bundle = held.as_ref().ok_or_else(bundle_gone)?;
            ship.push(ShipSource::Bundle(bundle), &repo).await
        })
    }

    fn firebase_deploy(&self, project: String) -> BoxFut<Result<(), String>> {
        let (ship, slot) = (Arc::clone(&self.ship), Arc::clone(&self.bundle));
        Box::pin(async move {
            let held = slot.read().await;
            let bundle = held.as_ref().ok_or_else(bundle_gone)?;
            ship.firebase_deploy(ShipSource::Bundle(bundle), &project)
                .await
        })
    }

    fn deploy(&self, project: String) -> BoxFut<Result<String, String>> {
        let (ship, slot) = (Arc::clone(&self.ship), Arc::clone(&self.bundle));
        Box::pin(async move {
            let held = slot.read().await;
            let bundle = held.as_ref().ok_or_else(bundle_gone)?;
            ship.deploy(ShipSource::Bundle(bundle), &project).await
        })
    }

    /// The review as its JSON. `BranchReview` and the structs in it list
    /// their fields in the order `branchReview` writes its object's keys,
    /// and serde_json keeps that order.
    fn branch_review(&self, to: BranchPush) -> BoxFut<Result<Value, String>> {
        let (ship, slot) = (Arc::clone(&self.ship), Arc::clone(&self.bundle));
        Box::pin(async move {
            let held = slot.read().await;
            let bundle = held.as_ref().ok_or_else(bundle_gone)?;
            let review = ship.branch_review(ShipSource::Bundle(bundle), &to).await?;
            serde_json::to_value(review).map_err(|e| e.to_string())
        })
    }

    fn push_branch(&self, to: BranchPush) -> BoxFut<Result<String, String>> {
        let (ship, slot) = (Arc::clone(&self.ship), Arc::clone(&self.bundle));
        Box::pin(async move {
            let held = slot.read().await;
            let bundle = held.as_ref().ok_or_else(bundle_gone)?;
            ship.push_branch(ShipSource::Bundle(bundle), &to).await
        })
    }

    /// The scratch folder removed, once: a second `done` finds no bundle
    /// and answers as the first did, as `rm` with `force` does of a folder
    /// already gone.
    fn done(&self) -> BoxFut<Result<(), String>> {
        let slot = Arc::clone(&self.bundle);
        Box::pin(async move {
            let taken = slot.write().await.take();
            match taken {
                Some(bundle) => bundle.done().await,
                None => Ok(()),
            }
        })
    }
}

/* ---------- the seed's source ---------- */

/// `seedSource()`'s object as the incubator's `IncubatorSource`.
pub struct RealSource(pub Arc<SeedSource>);

impl IncubatorSource for RealSource {
    fn extend_target(&self, target: String) -> BoxFut<Result<ExtendTarget, String>> {
        let source = Arc::clone(&self.0);
        Box::pin(async move { source.extend_target(&target).await })
    }

    fn upstream_license(&self, url: String) -> BoxFut<Result<Option<String>, String>> {
        let source = Arc::clone(&self.0);
        Box::pin(async move { source.upstream_license(&url).await })
    }

    fn rebuild(&self, spec: RebuildSpec) -> BoxFut<Result<SproutWork, String>> {
        let source = Arc::clone(&self.0);
        Box::pin(async move { source.rebuild(spec).await })
    }
}

/// Each wrapper through its trait object against the real thing: the files
/// and the seed on a temp folder, the vault, the deploy and the source on
/// the stand-ins their own modules' tests use. No request leaves the machine.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{ExecOptions, ExecResult, exec, git};
    use crate::pathx::{dirname, join};
    use crate::seed::seed_ops;
    use crate::seedgit::SEED_TEST_LOCK;
    use crate::seedmirror::{Bundle, bundle_seed};
    use crate::seedsource::{SeedSourceDeps, seed_source};
    use crate::shipper::{FetchFn, HttpRequest, HttpResponse, ShipDeps, ship_config};
    use crate::sprout::DISMISSED_DIR;
    use crate::vault::VaultConfig;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SP: &str = "sp_0123456789ab";
    const ROOT: &str = "/root";

    /* ---------- FilesStore ---------- */

    fn sprout(id: &str, title: &str) -> Value {
        json!({
            "id": id,
            "slug": "s",
            "title": title,
            "status": "queued",
            "repoId": "_incubator/s",
            "seedPath": "/root/_incubator/s",
            "prepared": false,
            "inputs": [],
            "clarified": false,
            "reclarify": false,
            "flows": [],
            "spent": { "runs": 0, "workMs": 0 },
            "createdAt": 1,
            "updatedAt": 1
        })
    }

    struct Store {
        _dir: tempfile::TempDir,
        /// the incubator's folder
        path: String,
        files: Arc<SproutFiles>,
        store: Arc<dyn IncubatorStore>,
    }

    fn store() -> Store {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let files = Arc::new(SproutFiles::new(ROOT, &path));
        Store {
            _dir: dir,
            store: Arc::new(FilesStore(Arc::clone(&files))),
            files,
            path,
        }
    }

    fn titles(listed: &[Value]) -> Vec<&str> {
        listed
            .iter()
            .map(|s| s["title"].as_str().unwrap())
            .collect()
    }

    #[tokio::test]
    async fn a_save_takes_the_record_as_it_is_at_the_call_and_lists_back() {
        let w = store();
        assert_eq!(w.store.list().await.unwrap(), Vec::<Value>::new());
        let mut s = sprout(SP, "first");
        let saving = w.store.save(&s);
        // changed after the call and before the await: the save holds the record of the call
        s["title"] = json!("second");
        saving.await.unwrap();
        // the root is the file's, not the record's
        assert_eq!(w.store.list().await.unwrap(), vec![sprout(SP, "first")]);
        let on_disk = std::fs::read_to_string(join(&join(&w.path, SP), "sprout.json")).unwrap();
        assert!(on_disk.contains(r#""root": "/root""#));
    }

    #[tokio::test]
    async fn saves_are_queued_at_the_call_not_when_their_futures_are_polled() {
        let w = store();
        let one = w.store.save(&sprout(SP, "one"));
        let two = w.store.save(&sprout(SP, "two"));
        // awaited the other way round: the writes still land in call order
        two.await.unwrap();
        one.await.unwrap();
        assert_eq!(titles(&w.store.list().await.unwrap()), ["two"]);
        // a save nobody waits for is written all the same, as a promise left alone is
        drop(w.store.save(&sprout(SP, "three")));
        w.files.idle().await;
        assert_eq!(titles(&w.store.list().await.unwrap()), ["three"]);
    }

    #[tokio::test]
    async fn an_input_name_already_taken_is_refused_in_buns_words() {
        let w = store();
        let inputs = join(&join(&w.path, SP), "inputs");
        let file = join(&inputs, "1-text.md");
        w.store
            .write_input(SP, "1-text.md", b"one".to_vec())
            .await
            .unwrap();
        let err = w
            .store
            .write_input(SP, "1-text.md", b"two".to_vec())
            .await
            .unwrap_err();
        // what `add_entry` in intake.rs reads to tell a name already taken
        assert!(err.starts_with("EEXIST:"), "{err}");
        assert_eq!(err, format!("EEXIST: file already exists, open '{file}'"));
        assert_eq!(w.store.read_input(SP, "1-text.md").await.unwrap(), b"one");
        // and what it does next: the file taken back, and the write again
        w.store.remove_input(SP, "1-text.md").await.unwrap();
        w.store
            .write_input(SP, "1-text.md", b"two".to_vec())
            .await
            .unwrap();
        assert_eq!(w.store.read_input(SP, "1-text.md").await.unwrap(), b"two");
        // nothing there is fine to remove, and is ENOENT to read
        w.store.remove_input(SP, "2-link.url").await.unwrap();
        assert_eq!(
            w.store.read_input(SP, "2-link.url").await.unwrap_err(),
            format!(
                "ENOENT: no such file or directory, open '{}'",
                join(&inputs, "2-link.url")
            )
        );
        // the store's own refusals cross as their words
        assert_eq!(
            w.store
                .write_input(SP, "../x", Vec::new())
                .await
                .unwrap_err(),
            "not an input name: ../x"
        );
        assert_eq!(
            w.store.read_input("nope", "a").await.unwrap_err(),
            "not a sprout id: nope"
        );
        assert_eq!(w.store.inputs_dir(SP), inputs);
        assert_eq!(w.store.inputs_dir("../nope"), "");
    }

    #[tokio::test]
    async fn the_index_the_run_answers_and_a_dismissal_reach_the_files() {
        let w = store();
        let home = join(&w.path, SP);
        w.store.save(&sprout(SP, "s")).await.unwrap();
        w.store.write_index(SP, "# Inputs\n").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(join(&home, "inputs.md")).unwrap(),
            "# Inputs\n"
        );

        assert_eq!(
            w.store.read_run_answers(SP).await.unwrap(),
            Vec::<Value>::new()
        );
        let answer = json!({
            "where": "build-new: build",
            "at": 5,
            "items": [{
                "question": "Which database?",
                "offered": ["Firestore", "none"],
                "picked": ["none"],
                "text": "",
                "answered": true
            }]
        });
        w.store
            .write_run_answers(SP, vec![answer.clone()])
            .await
            .unwrap();
        assert_eq!(w.store.read_run_answers(SP).await.unwrap(), vec![answer]);
        // beside the record, never under inputs/
        assert!(Path::new(&join(&home, "run-answers.json")).exists());
        // the TypeScript's words for an id that is no sprout's
        assert_eq!(
            w.store.read_run_answers("nope").await.unwrap_err(),
            "not a sprout id: nope"
        );
        assert_eq!(
            w.store
                .write_run_answers("nope", Vec::new())
                .await
                .unwrap_err(),
            "not a sprout id: nope"
        );

        w.store.dismiss(SP).await.unwrap();
        assert_eq!(w.store.list().await.unwrap(), Vec::<Value>::new());
        let away = join(&join(&w.path, DISMISSED_DIR), SP);
        assert!(Path::new(&join(&away, "sprout.json")).exists());
        assert!(Path::new(&join(&away, "run-answers.json")).exists());
        // gone already: the rename's own words
        assert_eq!(
            w.store.dismiss(SP).await.unwrap_err(),
            format!("ENOENT: no such file or directory, rename '{home}' -> '{away}'")
        );
    }

    #[tokio::test]
    async fn a_file_javascript_reads_and_serde_cannot_hold_is_an_error_in_words() {
        let w = store();
        let home = join(&w.path, SP);
        std::fs::create_dir_all(&home).unwrap();
        // a lone surrogate escape: a string to JavaScript, an error to serde
        std::fs::write(join(&home, "sprout.json"), r#"{"title":"\ud800"}"#).unwrap();
        let err = w.store.list().await.unwrap_err();
        assert_eq!(err, unheld("a sprout.json in the incubator's folder"));
        assert!(err.contains("JavaScript reads and this Rust port cannot"));
        std::fs::write(join(&home, "run-answers.json"), r#"["\ud800"]"#).unwrap();
        assert_eq!(
            w.store.read_run_answers(SP).await.unwrap_err(),
            unheld(&format!("{SP}'s run-answers.json"))
        );
        // text that is no JSON at all is the empty list, as in TypeScript
        std::fs::write(join(&home, "run-answers.json"), "{not json").unwrap();
        assert_eq!(
            w.store.read_run_answers(SP).await.unwrap(),
            Vec::<Value>::new()
        );
    }

    /* ---------- RealSeeds ---------- */

    fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(rel, text)| ((*rel).to_string(), (*text).to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_seed_is_made_read_written_committed_and_removed_through_the_trait() {
        // `commit` and `head_of` wait while a seed is busy, which other tests set for every path
        let _lock = SEED_TEST_LOCK.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let path = join(&join(&root, "_incubator"), "coin");
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let ops = seed_ops(
            "mini",
            Some(Arc::new({
                let told = Arc::clone(&told);
                move |p: &str| told.lock().unwrap().push(p.to_string())
            })),
        );
        let seeds: Arc<dyn IncubatorSeeds> = Arc::new(RealSeeds(Arc::new(ops)));

        assert!(!seeds.exists(&path));
        let files = pairs(&[
            (".canopy/brief.md", "# Coin\n"),
            (".canopy/inputs.md", "# Inputs\n"),
        ]);
        seeds.make(&path, files.clone(), None, SP).await.unwrap();
        assert!(seeds.exists(&path));
        assert_eq!(
            seeds
                .make(&path, files.clone(), None, SP)
                .await
                .unwrap_err(),
            format!("{path} is there already")
        );
        assert_eq!(
            seeds.read(&path, ".canopy/brief.md").await.unwrap(),
            Some("# Coin\n".into())
        );
        assert_eq!(seeds.read(&path, ".canopy/intent.md").await.unwrap(), None);
        let first = seeds.head_of(&path).await.unwrap();
        assert_eq!(first.len(), 40);

        seeds
            .write(&path, ".canopy/intent.md", "want\n")
            .await
            .unwrap();
        assert_eq!(
            seeds.read(&path, ".canopy/intent.md").await.unwrap(),
            Some("want\n".into())
        );
        let rels = vec![".canopy/intent.md".to_string()];
        let head = seeds
            .commit(&path, rels.clone(), "clarify: Coin")
            .await
            .unwrap()
            .expect("the seed's HEAD after the commit");
        assert_eq!(head.len(), 40);
        assert_ne!(head, first);
        assert_eq!(seeds.head_of(&path).await.unwrap(), head);
        let log = git(&path, &["log", "-1", "--format=%an <%ae>|%s"]).await;
        assert_eq!(log.stdout.trim(), "canopy <canopy@mini>|clarify: Coin");
        // with nothing new staged it is the HEAD still, never None
        assert_eq!(
            seeds.commit(&path, rels, "clarify: Coin").await.unwrap(),
            Some(head.clone())
        );
        assert_eq!(*told.lock().unwrap(), vec![path.clone(), path.clone()]);

        seeds.remove(&path, ".canopy/intent.md").await.unwrap();
        assert_eq!(seeds.read(&path, ".canopy/intent.md").await.unwrap(), None);
        // nothing there is fine
        seeds.remove(&path, ".canopy/intent.md").await.unwrap();
        // the seed's own refusals cross as their words
        assert_eq!(
            seeds.write(&path, "../out.md", "x").await.unwrap_err(),
            "../out.md is not a path inside the seed"
        );

        // an empty clone url is no clone, as `if (clone ...)` reads it
        let plain = join(&join(&root, "_incubator"), "plain");
        seeds
            .make(&plain, files, Some(String::new()), "sp_0123456789ac")
            .await
            .unwrap();
        assert_eq!(git(&plain, &["remote"]).await.stdout.trim(), "");
        // and a url that is no network origin is refused before anything is made
        let local = join(&join(&root, "_incubator"), "local");
        assert_eq!(
            seeds
                .make(&local, Vec::new(), Some("/tmp/somewhere".into()), SP)
                .await
                .unwrap_err(),
            "not a network git url: /tmp/somewhere"
        );
        assert!(!seeds.exists(&local));
    }

    /* ---------- RealAdvice ---------- */

    #[tokio::test]
    async fn advice_folds_into_the_list_and_reads_back_as_known() {
        let dir = tempfile::tempdir().unwrap();
        let files = AdviceFiles::new(dir.path().to_string_lossy().into_owned()).with_now(|| 10.0);
        let advice: Arc<dyn AdviceSink> = Arc::new(RealAdvice(Arc::new(files)));
        assert_eq!(advice.known().await.unwrap(), Vec::new());
        // no advice writes no list
        advice.fold(Vec::new(), SP, "Coin").await.unwrap();
        assert!(!dir.path().join("improvements.json").exists());

        let lesson = |file: Option<&str>| Advice {
            key: "scout-reads-npm".into(),
            lesson: "Scout reads npm.".into(),
            file: file.map(String::from),
            edit: None,
        };
        advice
            .fold(vec![lesson(Some("scout"))], SP, "Coin")
            .await
            .unwrap();
        advice
            .fold(vec![lesson(None)], "sp_0123456789ac", "Other")
            .await
            .unwrap();
        assert_eq!(
            advice.known().await.unwrap(),
            vec![KnownAdvice {
                key: "scout-reads-npm".into(),
                lesson: "Scout reads npm.".into(),
                count: 2,
            }]
        );
        assert!(dir.path().join("improvements.md").exists());
    }

    /* ---------- RealNotes ---------- */

    fn reply(status: u16, body: Value) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_string(),
        }
    }

    /// a fetch that answers from a script, one answer a request, and keeps what was asked
    fn scripted(
        script: Vec<Result<HttpResponse, String>>,
    ) -> (Arc<Mutex<Vec<HttpRequest>>>, FetchFn) {
        let seen: Arc<Mutex<Vec<HttpRequest>>> = Arc::default();
        let script = Arc::new(Mutex::new(script));
        let fetch: FetchFn = Arc::new({
            let seen = Arc::clone(&seen);
            move |req| {
                let seen = Arc::clone(&seen);
                let script = Arc::clone(&script);
                Box::pin(async move {
                    seen.lock().unwrap().push(req);
                    script.lock().unwrap().remove(0)
                })
            }
        });
        (seen, fetch)
    }

    #[tokio::test]
    async fn a_note_is_put_and_a_line_appended_and_a_refusal_is_its_message() {
        let (seen, fetch) = scripted(vec![
            Ok(reply(200, json!({ "rev": "7" }))),
            Ok(reply(202, json!({ "outboxId": 1 }))),
            Ok(reply(401, json!({ "error": "no token" }))),
            Err("Unable to connect.".into()),
        ]);
        let vault = VaultNotes::new(
            VaultConfig {
                url: "http://gw.test".into(),
                token: "t0k".into(),
            },
            fetch,
        );
        let notes: Arc<dyn NoteSink> = Arc::new(RealNotes(Arc::new(vault)));
        let owner = || NoteOwner {
            mark: format!("sprout: {SP}"),
            elsewhere: "coin-0123456789ab.md".into(),
            legacy: Vec::new(),
        };

        let put = notes
            .put("coin.md".into(), "# Coin\n".into(), None, owner())
            .await
            .unwrap();
        assert_eq!(
            put,
            NotePut {
                rev: Some("7".into()),
                path: "coin.md".into()
            }
        );
        notes
            .append("day.md".into(), "- one\n".into(), "# Day\n".into())
            .await
            .unwrap();
        // a `VaultError` is its message, the status left behind
        assert_eq!(
            notes
                .put(
                    "coin.md".into(),
                    "# Coin\n".into(),
                    Some("7".into()),
                    owner()
                )
                .await
                .unwrap_err(),
            "coin.md: no token"
        );
        // and a fetch that failed is the fetch's own words
        assert_eq!(
            notes
                .append("day.md".into(), "- two\n".into(), "# Day\n".into())
                .await
                .unwrap_err(),
            "Unable to connect."
        );

        let seen = seen.lock().unwrap();
        let bodies: Vec<&str> = seen.iter().map(|r| r.body.as_deref().unwrap()).collect();
        assert_eq!(
            bodies,
            [
                r##"{"op":"create","path":"coin.md","content":"# Coin\n"}"##,
                r##"{"op":"append","path":"day.md","content":"- one\n"}"##,
                r##"{"op":"replace","path":"coin.md","content":"# Coin\n","base_rev":"7"}"##,
                r##"{"op":"append","path":"day.md","content":"- two\n"}"##,
            ]
        );
        assert!(seen.iter().all(|r| r.url == "http://gw.test/write"));
    }

    /* ---------- RealShip ---------- */

    const REMOTE: &str = "https://github.com/eric/clms.git";

    async fn run_git(cwd: &str, args: &[&str]) -> String {
        let mut cmd = vec![
            "git",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        cmd.extend(args);
        let r = exec(
            &cmd,
            &ExecOptions {
                cwd: Some(cwd.to_string()),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(r.code, 0, "git {args:?} failed: {}", r.stderr);
        r.stdout.trim().to_string()
    }

    async fn commit_file(dir: &str, rel: &str, text: &str, msg: &str) -> String {
        let p = Path::new(dir).join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        run_git(dir, &["add", "-f", "--", rel]).await;
        run_git(dir, &["commit", "-qm", msg]).await;
        run_git(dir, &["rev-parse", "HEAD"]).await
    }

    /// a fetch for a test that must reach nothing
    fn no_fetch() -> FetchFn {
        Arc::new(|req: HttpRequest| {
            Box::pin(async move { Err(format!("a test asked for {}", req.url)) })
        })
    }

    fn vercel_cfg() -> crate::shipper::ShipConfig {
        let env = HashMap::from([("VERCEL_TOKEN".to_string(), "tok_secret".to_string())]);
        ship_config(&env, "mini")
    }

    /// An extend's hand-off on scratch repos, as the shipper's own tests set
    /// one up: a bare target, and a seed cloned from it on `new/s` with one
    /// commit past the base.
    #[tokio::test]
    async fn one_bundle_serves_the_review_and_the_push_and_goes_once_on_done() {
        // the real bundle waits while a seed is busy, which other tests set for every path
        let _lock = SEED_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let dir_s = dir.path().to_string_lossy().into_owned();
        let target = join(&dir_s, "clms.git");
        let first = join(&dir_s, "first");
        std::fs::create_dir(&first).unwrap();
        run_git(&first, &["init", "-q", "-b", "main"]).await;
        let base = commit_file(&first, "README.md", "clms\n", "first").await;
        run_git(&dir_s, &["clone", "-q", "--bare", &first, &target]).await;
        let seed = join(&dir_s, "seed");
        run_git(&dir_s, &["clone", "-q", &target, &seed]).await;
        run_git(&seed, &["checkout", "-q", "-b", "new/s"]).await;
        run_git(&seed, &["remote", "remove", "origin"]).await;
        let head = commit_file(
            &seed,
            "src/dark.ts",
            "export const dark = true;\n",
            "dark mode",
        )
        .await;

        // each bundle made, by the file it went to
        let made: Arc<Mutex<Vec<String>>> = Arc::default();
        let deps = ShipDeps {
            exec: Arc::new(|cmd, opts| Box::pin(async move { exec(&cmd, &opts).await })),
            fetch: no_fetch(),
            which: Arc::new(|_, _| None),
            remote: None,
            branch_remote: Some(Arc::new({
                let target = target.clone();
                move |r| {
                    if r == REMOTE {
                        target.clone()
                    } else {
                        "nowhere".into()
                    }
                }
            })),
            bundle: Some(Arc::new({
                let made = Arc::clone(&made);
                move |seed_path: String, file: String| {
                    made.lock().unwrap().push(file.clone());
                    Box::pin(async move { bundle_seed(&seed_path, &file, 300_000).await })
                }
            })),
        };
        let ship: Arc<dyn IncubatorShip> =
            Arc::new(RealShip(Arc::new(Shipper::new(vercel_cfg(), deps))));
        // no vercel CLI on this stand-in machine: the shipper's own words
        assert_eq!(
            ship.ready("vercel").as_deref(),
            Some("the vercel CLI is not installed on mini")
        );

        let load = ship.bundle(seed.clone()).await.unwrap();
        assert_eq!(load.head(), head);
        let file = made.lock().unwrap()[0].clone();
        let scratch = dirname(&file);
        assert!(Path::new(&file).exists());

        let to = BranchPush {
            remote: REMOTE.into(),
            want: REMOTE.into(),
            slug: "s".into(),
            base: base.clone(),
            head: head.clone(),
        };
        // the review as JSON, its keys in the order the TypeScript writes them
        let review = load.branch_review(to.clone()).await.unwrap();
        assert_eq!(
            review.to_string(),
            json!({
                "head": head,
                "base": base,
                "remote": REMOTE,
                "branch": "new/s",
                "commits": [{ "sha": head, "subject": "dark mode" }],
                "moreCommits": 0,
                "files": [{ "path": "src/dark.ts", "added": 1, "removed": 0 }],
                "moreFiles": 0,
                "flagged": []
            })
            .to_string()
        );
        assert_eq!(
            review.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "head",
                "base",
                "remote",
                "branch",
                "commits",
                "moreCommits",
                "files",
                "moreFiles",
                "flagged"
            ]
        );
        // nothing was sent anywhere by the review
        let refs = |bare: String| async move {
            git(
                &bare,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
            .await
            .stdout
            .trim()
            .to_string()
        };
        assert_eq!(
            refs(target.clone()).await,
            format!("refs/heads/main {base}")
        );

        let url = load.push_branch(to.clone()).await.unwrap();
        assert_eq!(url, "https://github.com/eric/clms/tree/new/s");
        assert_eq!(
            refs(target.clone()).await,
            format!("refs/heads/main {base}\nrefs/heads/new/s {head}")
        );
        // a refusal of the shipper's crosses as its words
        let moved = BranchPush {
            head: base.clone(),
            ..to.clone()
        };
        assert_eq!(
            load.push_branch(moved).await.unwrap_err(),
            format!(
                "the seed's HEAD is {}, not {}, the commit the hand-off was approved for",
                &head[..12],
                &base[..12]
            )
        );
        // the review and both pushes went from the one bundle
        assert_eq!(made.lock().unwrap().len(), 1);

        load.done().await.unwrap();
        assert!(!Path::new(&scratch).exists());
        // once: a second `done` has nothing to remove and answers the same
        load.done().await.unwrap();
        // the head is a plain field still, and a call finds no bundle
        assert_eq!(load.head(), head);
        assert_eq!(
            load.push_branch(to).await.unwrap_err(),
            "the seed's bundle was removed already"
        );
        assert_eq!(made.lock().unwrap().len(), 1);
    }

    /// The ship's own steps on a stand-in `gh`, a stand-in bundle and a
    /// stand-in git: what each call hands the shipper.
    #[tokio::test]
    async fn a_repo_is_made_under_its_claim_and_a_push_clones_the_bundle_it_was_given() {
        let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let bundles = Arc::new(AtomicUsize::new(0));
        let ok = |stdout: &str| ExecResult {
            code: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        };
        let deps = ShipDeps {
            exec: Arc::new({
                let calls = Arc::clone(&calls);
                move |cmd: Vec<String>, _opts: ExecOptions| {
                    calls.lock().unwrap().push(cmd.clone());
                    let said = cmd.join(" ");
                    Box::pin(async move {
                        if said == "gh api user --jq .login" {
                            ok("eric\n")
                        } else if said.starts_with("gh repo view") {
                            ExecResult::fail(1, "not found")
                        } else {
                            ok("")
                        }
                    })
                }
            }),
            fetch: no_fetch(),
            which: Arc::new(|bin, _| (bin == "vercel").then(|| "/usr/bin/vercel".into())),
            remote: None,
            branch_remote: None,
            bundle: Some(Arc::new({
                let bundles = Arc::clone(&bundles);
                move |_seed_path: String, file: String| {
                    bundles.fetch_add(1, Ordering::Relaxed);
                    Box::pin(async move {
                        match std::fs::write(&file, "a bundle") {
                            Ok(()) => Ok(Bundle {
                                head: "c0ffee".repeat(6) + "c0ff",
                            }),
                            Err(e) => Err(e.to_string()),
                        }
                    })
                }
            })),
        };
        let ship: Arc<dyn IncubatorShip> =
            Arc::new(RealShip(Arc::new(Shipper::new(vercel_cfg(), deps))));
        assert_eq!(ship.ready("vercel"), None);

        // the name is on record, through the claim, before gh is asked to make it
        let order: Arc<Mutex<Vec<String>>> = Arc::default();
        let claim = NameClaim {
            asked: None,
            ask: Arc::new({
                let (order, calls) = (Arc::clone(&order), Arc::clone(&calls));
                move |name| {
                    let made = calls
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|c| c.get(2).map(String::as_str) == Some("create"));
                    order
                        .lock()
                        .unwrap()
                        .push(format!("ask {name}, made {made}"));
                    Box::pin(async { Ok(()) })
                }
            }),
        };
        let repo = ship
            .create_repo("coin".into(), "Coin counter".into(), claim)
            .await
            .unwrap();
        assert_eq!(repo, "eric/coin");
        assert_eq!(*order.lock().unwrap(), ["ask eric/coin, made false"]);
        let create = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.get(2).map(String::as_str) == Some("create"))
            .cloned()
            .unwrap();
        assert_eq!(create[3], "eric/coin");
        assert_eq!(create.last().map(String::as_str), Some("Coin counter"));

        let load = ship.bundle("/seeds/coin".into()).await.unwrap();
        assert_eq!(load.head(), "c0ffee".repeat(6) + "c0ff");
        calls.lock().unwrap().clear();
        load.push("eric/coin".into()).await.unwrap();
        // the push cloned the bundle in hand, and made no second one
        assert_eq!(bundles.load(Ordering::Relaxed), 1);
        let clone = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.iter().any(|a| a == "clone"))
            .cloned()
            .unwrap();
        let file = clone[clone.len() - 2].clone();
        assert!(file.ends_with("/seed.bundle"), "{file}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a bundle");
        let push = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.iter().any(|a| a == "push"))
            .cloned()
            .unwrap();
        assert_eq!(
            push.last().cloned(),
            Some(format!("{}:refs/heads/main", load.head()))
        );
        load.done().await.unwrap();
        assert!(!Path::new(&file).exists());
        assert_eq!(
            load.push("eric/coin".into()).await.unwrap_err(),
            "the seed's bundle was removed already"
        );
    }

    /* ---------- RealSource ---------- */

    #[tokio::test]
    async fn a_source_reads_a_license_and_refuses_a_target_through_the_trait() {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let gh: crate::seedsource::ExecFn = Arc::new({
            let asked = Arc::clone(&asked);
            move |cmd: Vec<String>, _opts: ExecOptions| {
                let said = cmd.join(" ");
                asked.lock().unwrap().push(said.clone());
                Box::pin(async move {
                    if said == "gh api repos/up/lib" {
                        ExecResult {
                            code: 0,
                            stdout: json!({ "license": { "spdx_id": "MIT" } }).to_string(),
                            stderr: String::new(),
                        }
                    } else {
                        ExecResult::fail(1, "HTTP 404: Not Found")
                    }
                })
            }
        });
        let source: Arc<dyn IncubatorSource> =
            Arc::new(RealSource(Arc::new(seed_source(SeedSourceDeps {
                exec: Some(gh),
                repos: Arc::new(Vec::new),
                self_name: "mini".into(),
                bundle: None,
                clone_url: None,
                quiet: None,
                committed: None,
                owners: None,
                now: None,
            }))));

        assert_eq!(
            source
                .upstream_license("https://github.com/up/lib".into())
                .await
                .unwrap(),
            Some("MIT".into())
        );
        assert_eq!(*asked.lock().unwrap(), ["gh api repos/up/lib"]);
        assert_eq!(
            source
                .upstream_license("https://gitlab.com/up/lib".into())
                .await
                .unwrap_err(),
            "a renovate upstream must be a github.com repo, not https://gitlab.com/up/lib"
        );
        assert!(
            source
                .upstream_license("https://github.com/up/gone".into())
                .await
                .unwrap_err()
                .starts_with("gh cannot read github.com/up/gone: ")
        );
        // an extend's target: the source's own refusals, before any command runs
        assert_eq!(
            source.extend_target("  ".into()).await.unwrap_err(),
            "an extend pick names no repo"
        );
        assert_eq!(
            source.extend_target("clms".into()).await.unwrap_err(),
            "no repo in the workspace is clms"
        );
        assert_eq!(asked.lock().unwrap().len(), 2);
    }
}
