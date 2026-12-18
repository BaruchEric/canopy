//! The file watcher on real folders: a write reads its repo's status and
//! nothing more, writes under `.git/objects` and ignored folders read
//! nothing, a new `git init` is found without the 30-second rescan, a
//! watcher that cannot start reads down and its heal starts it, a removed
//! source's watcher goes, and the trees folder is watched once it is made.
//! The ones that watch run both ways a source is watched: one recursive
//! watch (macOS) and a watch per folder (Linux), which on macOS runs on
//! FSEvents' non-recursive watches.

use super::*;
use crate::app::Setup;
use canopy_auth::CallersMode;
use canopy_core::exec::{ExecOptions, exec};
use canopy_core::health::HealthState;
use canopy_core::store::{load_config_at, normalize, remove_source_at, save_config_at};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

/// how long a positive case may take: FSEvents can take a second to report,
/// and far longer while the whole suite loads a slow machine
const DEADLINE: Duration = Duration::from_secs(30);

struct Served {
    state: Arc<AppState>,
    _dir: tempfile::TempDir,
    base: String,
}

impl Served {
    fn root(&self) -> String {
        format!("{}/root", self.base)
    }
}

async fn git(args: &[&str]) {
    let mut argv = vec!["git", "-c", "user.name=t", "-c", "user.email=t@t"];
    argv.extend_from_slice(args);
    let r = exec(&argv, &ExecOptions::default()).await;
    assert_eq!(r.code, 0, "git {args:?}: {}", r.stderr);
}

/// A scratch root with the repos `app` and `web`, a config dir, and a
/// server on them with health and its watchers started, as `serve` starts
/// them; `prep` runs on the folder after `cfg` is saved, before the start.
async fn serve_with(cfg: Value, per_folder: bool, prep: impl FnOnce(&str)) -> Served {
    let dir = tempfile::tempdir().expect("a folder");
    let base = std::fs::canonicalize(dir.path())
        .expect("a path")
        .to_string_lossy()
        .into_owned();
    let (root, config) = (format!("{base}/root"), format!("{base}/config"));
    std::fs::create_dir_all(format!("{config}/trees")).expect("a folder");
    for repo in ["app", "web"] {
        git(&["init", "-q", "-b", "main", &format!("{root}/{repo}")]).await;
    }
    save_config_at(&config, &cfg).expect("write fixture config");
    prep(&base);
    let read_dir = config.clone();
    let state = Arc::new(
        AppState::start(Setup {
            root,
            config_dir: config.clone(),
            about: json!({}),
            config: Box::new(move || {
                load_config_at(&read_dir)
                    .map(normalize)
                    .map_err(|e| e.to_string())
            }),
            harnesses: Box::new(Vec::new),
            people: Arc::new(crate::people::People::new(&config)),
            gates: crate::gated::Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .expect("a start"),
    );
    let _ = state.me.set(Arc::downgrade(&state));
    if per_folder {
        state.watchers.per_folder();
    }
    start(&state).await;
    let health = crate::selfcheck::start(
        &state,
        crate::selfcheck::SelfDeps {
            callers: Arc::new(|| (CallersMode::Log, 0)),
            flows_lock: None,
        },
    );
    let _ = state.health.set(health);
    Served {
        state,
        _dir: dir,
        base,
    }
}

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while !ok().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "gave up waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// the watcher of every local source is running (a test writes only then:
/// FSEvents reports nothing from before its stream)
async fn watching(s: &Served, ids: &[&str]) {
    until("the watchers to run", async || {
        ids.iter().all(|id| s.state.watchers.running(id))
    })
    .await;
}

/// the next frame `ok` takes, within `wait`
async fn frame_within(
    rx: &mut Receiver<String>,
    wait: Duration,
    ok: impl Fn(&Value) -> bool,
) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Err(_) => return None,
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => return None,
            Ok(Ok(text)) => {
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                if ok(&v) {
                    return Some(v);
                }
            }
        }
    }
}

fn repo_frame(id: &str) -> impl Fn(&Value) -> bool {
    move |v: &Value| v["type"] == "repo" && v["repo"]["id"] == id
}

fn lists(v: &Value, file: &str) -> bool {
    v["repo"]["status"]["files"]
        .as_array()
        .is_some_and(|files| files.iter().any(|f| f["path"] == file))
}

async fn a_write_reads_its_repo_once(per_folder: bool) {
    let s = serve_with(json!({}), per_folder, |_| {}).await;
    watching(&s, &["launch", "trees"]).await;
    let mut rx = s.state.events.subscribe();
    std::fs::write(format!("{}/app/notes.txt", s.root()), "x").expect("a write");
    let first = frame_within(&mut rx, DEADLINE, repo_frame("app"))
        .await
        .expect("a repo frame for app");
    assert!(lists(&first, "notes.txt"), "{first}");
    // the read changes nothing on disk, so nothing asks for another
    let again = frame_within(&mut rx, Duration::from_secs(2), repo_frame("app")).await;
    assert!(again.is_none(), "a second frame with no write: {again:?}");
    s.state.stop().await;
}

#[tokio::test]
async fn a_file_written_in_a_repo_reads_that_repo_once() {
    a_write_reads_its_repo_once(false).await;
}

#[tokio::test]
async fn a_file_written_in_a_repo_reads_that_repo_once_watched_a_folder_at_a_time() {
    a_write_reads_its_repo_once(true).await;
}

async fn git_objects_and_ignored_folders_read_nothing(per_folder: bool) {
    let s = serve_with(json!({ "ignore": ["scratch"] }), per_folder, |base| {
        std::fs::create_dir_all(format!("{base}/root/app/node_modules/pkg")).expect("a folder");
    })
    .await;
    watching(&s, &["launch", "trees"]).await;
    let root = s.root();
    if per_folder {
        let watched = s.state.watchers.watched("launch");
        let has = |rel: &str| {
            watched
                .iter()
                .any(|p| *p == Path::new(&format!("{root}/{rel}")))
        };
        for rel in [
            "app",
            "app/.git",
            "app/.git/refs",
            "app/.git/refs/heads",
            "web/.git",
        ] {
            assert!(has(rel), "{rel} watched: {watched:?}");
        }
        for rel in [
            "app/node_modules",
            "app/node_modules/pkg",
            "app/.git/objects",
            "app/.git/hooks",
        ] {
            assert!(!has(rel), "{rel} not watched: {watched:?}");
        }
    }
    let mut rx = s.state.events.subscribe();
    for (folder, file) in [
        ("app/.git/objects/ab", "cdef"),
        ("app/.git/logs", "HEAD"),
        ("app/node_modules/pkg", "index.js"),
        ("app/node_modules/fresh", "index.js"),
        ("app/scratch", "out.txt"),
    ] {
        std::fs::create_dir_all(format!("{root}/{folder}")).expect("a folder");
        std::fs::write(format!("{root}/{folder}/{file}"), "x").expect("a write");
    }
    // the control: a plain file in another repo, written after them
    std::fs::write(format!("{root}/web/control.txt"), "x").expect("a write");
    let either = |v: &Value| repo_frame("web")(v) || repo_frame("app")(v);
    let seen = frame_within(&mut rx, DEADLINE, either)
        .await
        .expect("the control's frame");
    assert_eq!(seen["repo"]["id"], "web", "{seen}");
    // past the debounce and a margin, app's card was still not read
    let late = frame_within(&mut rx, REFRESH_WAIT * 3, repo_frame("app")).await;
    assert!(late.is_none(), "a frame for app: {late:?}");
    if per_folder {
        let watched = s.state.watchers.watched("launch");
        assert!(
            !watched.iter().any(|p| p.ends_with("node_modules/fresh")),
            "{watched:?}"
        );
        assert!(
            !watched.iter().any(|p| p.ends_with(".git/objects/ab")),
            "{watched:?}"
        );
    }
    s.state.stop().await;
}

#[tokio::test]
async fn writes_under_git_objects_and_ignored_folders_read_no_repo() {
    git_objects_and_ignored_folders_read_nothing(false).await;
}

#[tokio::test]
async fn writes_under_git_objects_and_ignored_folders_read_no_repo_watched_a_folder_at_a_time() {
    git_objects_and_ignored_folders_read_nothing(true).await;
}

async fn a_new_repo_is_found_without_the_rescan(per_folder: bool) {
    let s = serve_with(json!({}), per_folder, |_| {}).await;
    watching(&s, &["launch", "trees"]).await;
    let root = s.root();
    // one at the top, one in a folder made by the same command: its
    // contents are written before a per-folder watch on it can be in
    git(&["init", "-q", "-b", "main", &format!("{root}/fresh")]).await;
    git(&["init", "-q", "-b", "main", &format!("{root}/group/deep")]).await;
    // no 30-second rescan runs in a test: only the watcher can find them
    until("the new repos on the board", async || {
        let board = s.state.result.read().await;
        ["fresh", "group/deep"]
            .iter()
            .all(|id| board.repos.iter().any(|r| r.id == *id))
    })
    .await;
    // the found repo's files now read its own card
    let mut rx = s.state.events.subscribe();
    std::fs::write(format!("{root}/group/deep/a.txt"), "x").expect("a write");
    let v = frame_within(&mut rx, DEADLINE, repo_frame("group/deep"))
        .await
        .expect("a frame for the new repo");
    assert!(lists(&v, "a.txt"), "{v}");
    s.state.stop().await;
}

#[tokio::test]
async fn a_new_git_init_under_the_source_is_found_without_the_rescan() {
    a_new_repo_is_found_without_the_rescan(false).await;
}

#[tokio::test]
async fn a_new_git_init_under_the_source_is_found_without_the_rescan_watched_a_folder_at_a_time() {
    a_new_repo_is_found_without_the_rescan(true).await;
}

/// A source given by a path through a symlink: the watcher's events carry
/// the path as it was given, so they still fall under the source.
async fn a_source_through_a_symlink_reads_its_repos(per_folder: bool) {
    let s = serve_with(json!({}), per_folder, |base| {
        std::fs::create_dir_all(format!("{base}/real")).expect("a folder");
        std::os::unix::fs::symlink(format!("{base}/real"), format!("{base}/link")).expect("a link");
        let cfg = json!({ "sources": [
            { "id": "linked", "label": "Linked", "kind": "local", "path": format!("{base}/link") }
        ]});
        save_config_at(&format!("{base}/config"), &cfg).expect("a config");
    })
    .await;
    watching(&s, &["linked"]).await;
    let lib = format!("{}/link/lib", s.base);
    git(&["init", "-q", "-b", "main", &lib]).await;
    until("the repo under the linked source", async || {
        s.state
            .result
            .read()
            .await
            .repos
            .iter()
            .any(|r| r.id == "linked:lib")
    })
    .await;
    let mut rx = s.state.events.subscribe();
    std::fs::write(format!("{lib}/a.txt"), "x").expect("a write");
    let v = frame_within(&mut rx, DEADLINE, repo_frame("linked:lib"))
        .await
        .expect("a frame for the linked repo");
    assert!(lists(&v, "a.txt"), "{v}");
    s.state.stop().await;
}

#[tokio::test]
async fn a_source_given_through_a_symlink_reads_its_repos() {
    a_source_through_a_symlink_reads_its_repos(false).await;
}

#[tokio::test]
async fn a_source_given_through_a_symlink_reads_its_repos_watched_a_folder_at_a_time() {
    a_source_through_a_symlink_reads_its_repos(true).await;
}

#[tokio::test]
async fn a_watcher_that_cannot_start_reads_down_its_heal_starts_it_and_a_removed_source_lets_it_go()
{
    let s = serve_with(json!({}), false, |base| {
        let cfg = json!({ "sources": [
            { "id": "away", "label": "Away", "kind": "local", "path": format!("{base}/away") }
        ]});
        save_config_at(&format!("{base}/config"), &cfg).expect("a config");
    })
    .await;
    let check = "canopy:watch:away";
    let hub = s.state.health.get().expect("health").hub.clone();
    until("the check to read the failed start", async || {
        hub.get(check).is_some_and(|c| {
            c.state != HealthState::Ok
                && c.why
                    .as_deref()
                    .is_some_and(|w| w.starts_with("it could not start: "))
        })
    })
    .await;
    assert!(matches!(
        s.state.watchers.probe("away"),
        ProbeResult::Down { why, .. } if why.contains(&format!("{}/away", s.base))
    ));
    // the folder is there now: the heal starts the watcher
    let away = format!("{}/away", s.base);
    std::fs::create_dir_all(&away).expect("a folder");
    hub.heal(check).await.expect("a heal");
    until("the check ok", async || {
        hub.get(check).is_some_and(|c| c.state == HealthState::Ok)
    })
    .await;
    assert!(s.state.watchers.running("away"));
    // and it watches: a repo made there reaches the board
    git(&["init", "-q", "-b", "main", &format!("{away}/lib")]).await;
    until("the repo under the healed source", async || {
        s.state
            .result
            .read()
            .await
            .repos
            .iter()
            .any(|r| r.id == "away:lib")
    })
    .await;
    // the source removed: its watcher and its check go with the scan
    remove_source_at(&format!("{}/config", s.base), "away").expect("a removal");
    s.state.rescan().await.expect("a rescan");
    assert!(!s.state.watchers.running("away"));
    assert!(matches!(
        s.state.watchers.probe("away"),
        ProbeResult::Down { why, .. } if why == "not watching"
    ));
    until("the check gone", async || hub.get(check).is_none()).await;
    s.state.stop().await;
}

#[tokio::test]
async fn a_source_folder_removed_stops_its_watcher_in_its_own_words() {
    let s = serve_with(json!({}), false, |base| {
        std::fs::create_dir_all(format!("{base}/away")).expect("a folder");
        let cfg = json!({ "sources": [
            { "id": "away", "label": "Away", "kind": "local", "path": format!("{base}/away") }
        ]});
        save_config_at(&format!("{base}/config"), &cfg).expect("a config");
    })
    .await;
    watching(&s, &["away"]).await;
    std::fs::remove_dir_all(format!("{}/away", s.base)).expect("a removal");
    let hub = s.state.health.get().expect("health").hub.clone();
    until("the check to read the stop", async || {
        hub.get("canopy:watch:away").is_some_and(|c| {
            c.state != HealthState::Ok
                && c.why
                    .as_deref()
                    .is_some_and(|w| w.starts_with("it stopped: "))
        })
    })
    .await;
    s.state.stop().await;
}

#[tokio::test]
async fn the_trees_folder_reads_ok_unmade_and_is_watched_once_a_scan_finds_it() {
    let s = serve_with(json!({}), false, |base| {
        std::fs::remove_dir_all(format!("{base}/config/trees")).expect("a removal");
    })
    .await;
    watching(&s, &["launch"]).await;
    until("the trees check ok", async || {
        s.state
            .health
            .get()
            .and_then(|h| h.hub.get("canopy:watch:trees"))
            .is_some_and(|c| c.state == HealthState::Ok)
    })
    .await;
    assert!(!s.state.watchers.running("trees"));
    std::fs::create_dir_all(format!("{}/config/trees", s.base)).expect("a folder");
    s.state.rescan().await.expect("a rescan");
    watching(&s, &["trees"]).await;
    s.state.stop().await;
}

#[test]
fn a_path_routes_to_the_deepest_repo_that_holds_it() {
    let ignore: Vec<String> = vec!["node_modules".into(), "target".into()];
    let repos = vec![
        (".".to_string(), ".".to_string()),
        ("a".to_string(), "a".to_string()),
        ("a/b".to_string(), "a/b".to_string()),
    ];
    let refresh = |repo: &str, health: bool| Route::Refresh {
        repo: repo.into(),
        health,
    };
    assert_eq!(route("a/x.ts", &ignore, &repos), refresh("a", false));
    assert_eq!(route("a/b/x.ts", &ignore, &repos), refresh("a/b", false));
    assert_eq!(route("a", &ignore, &repos), refresh("a", false));
    assert_eq!(route("ab/x", &ignore, &repos), refresh(".", false));
    assert_eq!(route("", &ignore, &repos), refresh(".", false));
    assert_eq!(route("a/.git/HEAD", &ignore, &repos), refresh("a", false));
    assert_eq!(
        route("a/.git/refs/heads/main", &ignore, &repos),
        refresh("a", false)
    );
    assert_eq!(
        route("a/.canopy/health.json", &ignore, &repos),
        refresh("a", true)
    );
    assert_eq!(route("a/.canopy", &ignore, &repos), refresh("a", true));
    assert_eq!(
        route(".canopy/health.json", &ignore, &repos),
        refresh(".", true)
    );
    assert_eq!(
        route("a/.canopy/other.json", &ignore, &repos),
        refresh("a", false)
    );
    for quiet in [
        "a/.git/objects/ab/cd",
        "a/.git/logs/HEAD",
        "a/.git/index.lock",
        "a/.git",
        "a/node_modules/x.js",
        "node_modules/a/b",
        "a/b/target/debug/x",
    ] {
        assert_eq!(route(quiet, &ignore, &repos), Route::Nothing, "{quiet}");
    }
    // with no repo at the source's folder
    let repos = &repos[1..];
    assert_eq!(route("loose.txt", &ignore, repos), Route::Nothing);
    assert_eq!(
        route("n/.git/HEAD", &ignore, repos),
        Route::NewGit("n".into())
    );
    assert_eq!(
        route("x/y/.git/refs/heads", &ignore, repos),
        Route::NewGit("x/y".into())
    );
    assert_eq!(
        route(".git/HEAD", &ignore, repos),
        Route::NewGit(String::new())
    );
    assert_eq!(route("n/.git/objects/1", &ignore, repos), Route::Nothing);
}

/// A `git init` that writes on while the walk of its folder is on its way
/// to a watch: what it made in that gap is found by the listing after the
/// watch, and its `refs` are watched.
#[test]
fn what_is_made_between_a_folders_listing_and_its_watch_is_found_and_watched() {
    let dir = tempfile::tempdir().expect("a folder");
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(lib.join(".git")).expect("a folder");
    let mut passes: Vec<Vec<PathBuf>> = vec![];
    let mut found = vec![];
    watch_walked(
        vec![(lib.clone(), Place::Tree)],
        &[],
        HashSet::new(),
        Some(&mut found),
        |dirs| {
            // git finishes after the walk listed an empty `.git`, before
            // the first watches are in
            if passes.is_empty() {
                std::fs::create_dir_all(lib.join(".git/refs/heads")).expect("a folder");
                std::fs::write(lib.join(".git/HEAD"), "ref: refs/heads/main").expect("a write");
                std::fs::create_dir_all(lib.join("src")).expect("a folder");
            }
            passes.push(dirs);
            Ok(())
        },
    )
    .expect("the watches");
    assert_eq!(passes.len(), 2, "{passes:?}");
    assert_eq!(passes[0], [lib.clone(), lib.join(".git")]);
    let mut second = passes[1].clone();
    second.sort();
    assert_eq!(
        second,
        [
            lib.join(".git/refs"),
            lib.join(".git/refs/heads"),
            lib.join("src")
        ]
    );
    let mut listed = found.clone();
    listed.sort();
    assert_eq!(
        listed,
        [
            lib.join(".git"),
            lib.join(".git/HEAD"),
            lib.join(".git/refs"),
            lib.join(".git/refs/heads"),
            lib.join("src"),
        ]
    );

    // a folder watched before the call is listed and gets no second watch
    let mut passes: Vec<Vec<PathBuf>> = vec![];
    watch_walked(
        vec![(lib.clone(), Place::Tree)],
        &[],
        HashSet::from([lib.clone()]),
        None,
        |dirs| {
            passes.push(dirs);
            Ok(())
        },
    )
    .expect("the watches");
    let mut all = passes.concat();
    all.sort();
    assert_eq!(
        all,
        [
            lib.join(".git"),
            lib.join(".git/refs"),
            lib.join(".git/refs/heads"),
            lib.join("src"),
        ]
    );
}

#[test]
fn a_folder_is_walked_unless_ignored_or_a_part_of_git_no_card_follows() {
    let ignore: Vec<String> = vec!["node_modules".into()];
    assert_eq!(place_of("", &ignore), Some(Place::Tree));
    assert_eq!(place_of("a/src", &ignore), Some(Place::Tree));
    assert_eq!(place_of("a/.git", &ignore), Some(Place::Git));
    assert_eq!(
        place_of("a/.git/refs/heads/feat", &ignore),
        Some(Place::Refs)
    );
    assert_eq!(place_of("a/.git/worktrees/x", &ignore), Some(Place::Refs));
    assert_eq!(place_of("a/.git/objects", &ignore), None);
    assert_eq!(place_of("a/node_modules/x", &ignore), None);

    let dir = tempfile::tempdir().expect("a folder");
    let root = dir.path();
    for rel in [
        "a/src/deep",
        "a/.git/refs/heads/feat",
        "a/.git/objects/ab",
        "a/.git/worktrees/t",
        "a/node_modules/pkg",
        "b",
    ] {
        std::fs::create_dir_all(root.join(rel)).expect("a folder");
    }
    std::fs::write(root.join("a/.git/HEAD"), "ref: refs/heads/main").expect("a write");
    std::os::unix::fs::symlink(root.join("b"), root.join("a/link")).expect("a link");
    let (mut dirs, mut seen) = (vec![], vec![]);
    folders(
        root,
        Place::Tree,
        &ignore,
        &HashSet::new(),
        &mut dirs,
        Some(&mut seen),
    );
    let mut rels: Vec<String> = dirs
        .iter()
        .map(|(d, _)| {
            d.strip_prefix(root)
                .unwrap_or(d)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    rels.sort();
    assert_eq!(
        rels,
        [
            "",
            "a",
            "a/.git",
            "a/.git/refs",
            "a/.git/refs/heads",
            "a/.git/refs/heads/feat",
            "a/.git/worktrees",
            "a/.git/worktrees/t",
            "a/src",
            "a/src/deep",
            "b",
        ]
    );
    // what the walk listed, for a folder that appeared after its contents
    assert!(seen.contains(&root.join("a/.git/HEAD")));
    assert!(seen.contains(&root.join("a/link")));
    assert!(!seen.contains(&root.join("a/node_modules/pkg")));
}
