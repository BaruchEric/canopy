//! A seed canopy holds its git out of (`src/server/seedbusy.test.ts`), and
//! a stage alive in one seed of an isolated backend
//! (`src/server/seedrunner.test.ts`).
//!
//! While a stage process or check is alive in a seed, canopy runs no git
//! there (`seedgit.rs`). A status read asked for meanwhile keeps the card's
//! last status, not an error, and is read once the seed is quiet again.
//!
//! The TypeScript starts one server for each file and its tests build on
//! each other's leftovers. A Rust test has a runtime of its own, so each
//! test here starts its own server and makes what the TypeScript's earlier
//! tests left behind. This server watches no files yet: where the
//! TypeScript waits for its watcher to ask for a read, a test asks with a
//! rescan, and says so.

use super::server_tests::{World, dirty_files, fresh, rescan, runs};
use crate::keeper::testkit::{
    Opts, RunnerSetup, Served, StageRunner, busy_for, delete, get, post_json, repo_at, run,
    set_seed_roots, until,
};
use canopy_core::seed::{seed_ops, write_seed};
use canopy_core::seedgit::{SEED_AWAY, seed_busy};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

/// a seed's card off the tree
async fn card(s: &Served, id: &str) -> Value {
    let tree = get(&s.addr, "/api/tree").await.json();
    let repos = tree["repos"].as_array().cloned().unwrap_or_default();
    let found = repos.into_iter().find(|r| r["id"] == id);
    found.unwrap_or_else(|| panic!("{id} is not in the tree"))
}

/// `(status?.files ?? []).length`
fn files(card: &Value) -> usize {
    card["status"]["files"].as_array().map_or(0, Vec::len)
}

/// a run started on a seed by hand; its id
async fn run_on(s: &Served, seed: &str, note: &str) -> String {
    let ask = json!({ "action": "ask", "note": note });
    let path = format!("/api/repos/run?id=_incubator%2F{seed}");
    let res = post_json(&s.addr, &path, &ask).await;
    assert_eq!(res.status, 201, "{}", res.error());
    res.json()["id"].as_str().expect("an id").to_string()
}

fn append(path: &str, text: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("the file");
    file.write_all(text.as_bytes()).expect("the edit");
}

// ---------- a busy seed ----------

/// A server whose seed's runs start here, as on a backend with
/// `CANOPY_INCUBATOR_UNISOLATED=1`, and a flag in the place of the server's
/// own word on whether its seeds are busy (`setSeedBusy(() => busy)`).
async fn busy_seed() -> (World, String, Served, Arc<AtomicBool>) {
    let w = fresh();
    let seed = w.coin().await;
    let s = w
        .serve(Opts {
            unisolated: true,
            ..Opts::default()
        })
        .await;
    // after the server's own hook, which this stands in for
    let busy = Arc::new(AtomicBool::new(false));
    let says = busy.clone();
    busy_for(
        &w.root,
        Arc::new(move |_: &str| says.load(Ordering::SeqCst)),
    );
    (w, seed, s, busy)
}

#[tokio::test]
async fn a_run_that_ends_while_the_seed_is_busy_is_judged_on_no_status_not_the_last_one() {
    let (_w, seed, s, busy) = busy_seed().await;
    let id = run_on(&s, "coin", "say hi").await;
    // the seed's check starts as the run ends, and the seed moved meanwhile
    append(&format!("{seed}/a.txt"), "moved\n");
    busy.store(true, Ordering::SeqCst);
    post_json(&s.addr, "/api/runs/stop", &json!({ "id": id })).await;
    // The TypeScript sleeps 300 ms for the run's end to be read. Here the
    // runner says when it has read it.
    if let Some(ended) = s.state.runs.runner.when_ended(&id) {
        ended.await;
    }
    let all = runs(&s).await;
    let ended = all
        .iter()
        .find(|r| r["id"] == id.as_str())
        .expect("the run");
    assert!(ended.get("outcome").is_none(), "{ended}");
    busy.store(false, Ordering::SeqCst);
    until("the read once quiet", async || {
        files(&card(&s, "_incubator/coin").await) == 1
    })
    .await;
    delete(&s.addr, &format!("/api/runs?id={id}")).await;
    run(&["git", "-C", &seed, "checkout", "-q", "--", "a.txt"]).await;
    // the TypeScript's watcher sees the checkout; here a rescan asks
    rescan(&s).await;
    until("the clean read", async || {
        files(&card(&s, "_incubator/coin").await) == 0
    })
    .await;
    s.stop().await;
}

#[tokio::test]
async fn a_rescan_keeps_its_last_status_not_the_refusal() {
    let (_w, _seed, s, busy) = busy_seed().await;
    assert!(!card(&s, "_incubator/coin").await["status"].is_null());
    busy.store(true, Ordering::SeqCst);
    rescan(&s).await;
    let repo = card(&s, "_incubator/coin").await;
    assert!(repo.get("error").is_none(), "{repo}");
    assert_eq!(repo["status"]["branch"], "main");
    busy.store(false, Ordering::SeqCst);
    s.stop().await;
}

#[tokio::test]
async fn a_rescan_whose_read_was_refused_keeps_the_last_status_even_once_the_seed_is_quiet() {
    let (w, _seed, s, busy) = busy_seed().await;
    assert!(!card(&s, "_incubator/coin").await["status"].is_null());
    // busy for the scan's own reads (the remotes, then the status), quiet by
    // the time the scan is folded in
    let reads = Arc::new(AtomicI64::new(2));
    let left = reads.clone();
    busy_for(
        &w.root,
        Arc::new(move |_: &str| left.fetch_sub(1, Ordering::SeqCst) > 0),
    );
    rescan(&s).await;
    let repo = card(&s, "_incubator/coin").await;
    assert!(repo.get("error").is_none(), "{repo}");
    assert_eq!(repo["status"]["branch"], "main");
    // both of the busy answers went to the scan
    assert!(reads.load(Ordering::SeqCst) <= 0);
    let says = busy.clone();
    busy_for(
        &w.root,
        Arc::new(move |_: &str| says.load(Ordering::SeqCst)),
    );
    s.stop().await;
}

#[tokio::test]
async fn an_edit_made_while_it_is_busy_is_read_once_it_is_quiet() {
    let (_w, seed, s, busy) = busy_seed().await;
    busy.store(true, Ordering::SeqCst);
    append(&format!("{seed}/a.txt"), "more\n");
    // The TypeScript waits 900 ms, past its watcher's debounce, and finds
    // nothing read yet. Here a rescan asks for the read the watcher would,
    // and it is put off.
    rescan(&s).await;
    assert_eq!(files(&card(&s, "_incubator/coin").await), 0);
    busy.store(false, Ordering::SeqCst);
    until("the deferred read", async || {
        files(&card(&s, "_incubator/coin").await) == 1
    })
    .await;
    s.stop().await;
}

// ---------- a stage alive in one seed, on an isolated backend ----------

const PICK: &str = ".canopy/pick.json";

/// A server whose seed git goes through a real stage runner, with two
/// seeds. `CountingClient` in the TypeScript counts the git the server's
/// client is asked for, by seed. Here the runner's own git is a script
/// that writes the seed it runs in to a file and then runs git, so the
/// count is of what the runner ran.
struct Through {
    w: World,
    runner: StageRunner,
    s: Served,
    /// the file the runner's git writes its seed to, a line a call
    counted: String,
}

impl Through {
    fn gits(&self) -> Vec<String> {
        self.calls().into_iter().map(|(seed, _)| seed).collect()
    }

    /// each call's seed and its arguments
    fn calls(&self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(&self.counted).unwrap_or_default();
        text.lines()
            .map(|line| {
                let (seed, args) = line.split_once('\t').unwrap_or((line, ""));
                (seed.to_string(), args.to_string())
            })
            .collect()
    }

    /// `client.gits.length = 0`
    fn forget_gits(&self) {
        std::fs::write(&self.counted, "").expect("the count");
    }
}

async fn through() -> Through {
    use std::os::unix::fs::PermissionsExt;
    let w = fresh();
    repo_at(&w.seed("alpha")).await;
    repo_at(&w.seed("beta")).await;
    let (git, counted) = (
        format!("{}/counting-git", w.base),
        format!("{}/gits", w.base),
    );
    let script = format!(
        "#!/bin/sh\nprintf '%s\\t%s\\n' \"$(pwd -P)\" \"$*\" >> '{counted}'\nexec git \"$@\"\n"
    );
    std::fs::write(&git, script).expect("the counting git");
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).expect("its mode");
    let runner = StageRunner::start(&RunnerSetup {
        programs: json!({ "claude": "/usr/bin/true", "codex": "/nonexistent/codex", "git": git }),
        // the counting git sits in the test's own temp folder, and the git
        // on this machine's PATH may sit in a folder its user owns
        unwritable: true,
        ..w.runner("/usr/bin/true", "/nonexistent/codex")
    })
    .await;
    let s = w
        .serve(Opts {
            socket: Some(w.sock()),
            watch: Some((50, crate::stages::STAGE_GRACE_MS)),
            ..Opts::default()
        })
        .await;
    // The server's first scan runs before its first hello, so both seeds'
    // reads were refused and are read a second later, as in the TypeScript.
    until("the seeds' first read", async || {
        dirty_files(&s, "_incubator/alpha").await == 0
            && dirty_files(&s, "_incubator/beta").await == 0
    })
    .await;
    Through {
        w,
        runner,
        s,
        counted,
    }
}

/// what the test's own git says in `path`; empty when it fails
async fn git_says(path: &str, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

async fn last_subject(path: &str) -> String {
    git_says(path, &["log", "-1", "--format=%s"]).await
}

fn pick(seed: &str, why: &str) {
    let text = format!("{{\"kind\":\"new\",\"host\":\"vercel\",\"why\":\"{why}\"}}\n");
    write_seed(std::path::Path::new(seed), PICK, &text).expect("the pick");
}

#[tokio::test]
async fn holds_that_seed_alone_the_other_s_scout_to_build_commit_goes_through_at_once_through_the_runner()
 {
    let t = through().await;
    let (alpha, beta) = (t.w.seed("alpha"), t.w.seed("beta"));
    let id = run_on(&t.s, "beta", "hi").await;
    assert!(seed_busy(&beta));
    assert!(!seed_busy(&alpha));

    // what Incubator.scouted() does once scout passes
    let seeds = seed_ops("mini", None);
    pick(&alpha, "x");
    t.forget_gits();
    // The TypeScript gives the commit 3 s. It waits for no stage here, so
    // any end while beta's run is alive shows the same.
    let limit = std::time::Duration::from_secs(15);
    let head = tokio::time::timeout(limit, seeds.commit(&alpha, &[PICK], "scout: alpha"))
        .await
        .expect("alpha's commit waits for no stage in beta")
        .expect("alpha's commit");
    assert_eq!(head, git_says(&alpha, &["rev-parse", "HEAD"]).await);
    assert_eq!(last_subject(&alpha).await, "scout: alpha");
    // canopy ran none of it here. The TypeScript's fake client counts the
    // commit's gits alone; this git counts every call the runner makes, and
    // the server's own reads (of beta, or a rescan of the root) can land in
    // the window on a loaded machine, so those may show reads but never the
    // commit's writes.
    let calls = t.calls();
    let writes = |args: &str| {
        args.split_whitespace()
            .any(|word| matches!(word, "add" | "commit" | "update-ref" | "reset"))
    };
    assert!(
        calls
            .iter()
            .any(|(seed, args)| *seed == alpha && args.split_whitespace().any(|w| w == "commit")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .all(|(seed, args)| *seed == alpha || !writes(args)),
        "{calls:?}"
    );

    // alpha's card reads at once: the TypeScript's watcher asks, a rescan here
    std::fs::write(format!("{alpha}/a.txt"), "moved\n").expect("the edit");
    rescan(&t.s).await;
    until("alpha's fresh status", async || {
        dirty_files(&t.s, "_incubator/alpha").await == 1
    })
    .await;

    // beta's own commit still waits for beta's stage
    pick(&beta, "y");
    let mut beta_commit = Box::pin(seeds.commit(&beta, &[PICK], "scout: beta"));
    // as the TypeScript: 600 ms in which a held commit does not end
    let held = std::time::Duration::from_millis(600);
    assert!(tokio::time::timeout(held, &mut beta_commit).await.is_err());
    assert_eq!(last_subject(&beta).await, "one");
    post_json(&t.s.addr, "/api/runs/stop", &json!({ "id": id })).await;
    beta_commit.await.expect("beta's commit");
    assert_eq!(last_subject(&beta).await, "scout: beta");
    t.s.stop().await;
    t.runner.stop().await;
}

#[tokio::test]
async fn a_seed_s_mirror_follows_its_run_s_outcome_made_through_the_runner_a_seed_takes_no_peer_action()
 {
    let t = through().await;
    let beta = t.w.seed("beta");
    // what the TypeScript's test before this one left: canopy's commit in
    // beta, and a run there that was stopped
    pick(&beta, "y");
    let seeds = seed_ops("mini", None);
    seeds
        .commit(&beta, &[PICK], "scout: beta")
        .await
        .expect("beta's commit");
    t.forget_gits();
    let id = run_on(&t.s, "beta", "hi").await;
    post_json(&t.s.addr, "/api/runs/stop", &json!({ "id": id })).await;

    let mirror = canopy_core::seedmirror::mirror_path(&t.w.root, "beta");
    until("beta's mirror at beta's HEAD", async || {
        let head = git_says(&beta, &["rev-parse", "HEAD"]).await;
        !head.is_empty() && git_says(&mirror, &["rev-parse", "HEAD"]).await == head
    })
    .await;
    assert_eq!(last_subject(&mirror).await, "scout: beta");
    assert!(t.gits().contains(&beta));
    // A seed served through the stage runner takes no peer action.
    let ask = json!({ "action": "sync", "peer": "mac" });
    let res = post_json(&t.s.addr, "/api/repos/peer?id=_incubator%2Fbeta", &ask).await;
    assert_eq!(res.status, 400);
    assert_eq!(
        res.error(),
        "peer sync covers local repos under the launch root"
    );
    t.s.stop().await;
    t.runner.stop().await;
}

#[tokio::test]
async fn a_runner_that_cannot_run_git_keeps_the_card_s_last_status_and_nothing_runs_here() {
    let t = through().await;
    let alpha = t.w.seed("alpha");
    let was = card(&t.s, "_incubator/alpha").await;
    assert!(!was["status"].is_null(), "{was}");
    t.runner.stop().await;
    let r = canopy_core::exec::git(&alpha, &["status", "--porcelain"]).await;
    assert_eq!(r.code, 128);
    assert!(r.stderr.contains(SEED_AWAY), "{}", r.stderr);
    rescan(&t.s).await;
    let after = card(&t.s, "_incubator/alpha").await;
    assert!(after.get("error").is_none(), "{after}");
    assert_eq!(after["status"]["branch"], "main");
    t.s.stop().await;
}

#[tokio::test]
async fn a_stopped_server_s_seeds_stay_away_git_in_flight_there_never_falls_back_to_here() {
    let t = through().await;
    let alpha = t.w.seed("alpha");
    t.s.stop().await;
    let r = canopy_core::exec::git(&alpha, &["status", "--porcelain"]).await;
    assert_eq!(r.code, 128);
    assert!(r.stderr.contains(SEED_AWAY), "{}", r.stderr);
    // Another backend's seeds (a later server, a test) are not this one's to
    // hold. The TypeScript puts the roots back after; a test's roots here
    // only grow, as every server in this process adds its own.
    let other = format!("{}/other/_incubator", t.w.base);
    let gamma = format!("{other}/gamma");
    repo_at(&gamma).await;
    set_seed_roots(std::slice::from_ref(&other));
    let o = canopy_core::exec::git(&gamma, &["rev-parse", "--is-inside-work-tree"]).await;
    assert_eq!(o.stdout.trim(), "true");
    t.runner.stop().await;
}
