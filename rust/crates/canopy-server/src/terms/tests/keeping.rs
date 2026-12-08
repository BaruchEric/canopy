//! Kept shells against a real server on a scratch tmux, as
//! src/server/keep.test.ts and keep-sweep.test.ts against a scratch server.
//! Most tests need neither a broker nor the sweep's hub; the broker case uses
//! a loopback registry and the same disposable tmux approach as the others.

use super::*;
use crate::terms::keeping::SweepEnd;
use canopy_core::keep::{keep_dir, write_kept};
use canopy_core::tmux::snapshot_args;

async fn post(addr: &str, path: &str, body: Value) -> (u16, Value) {
    let (status, text) = http(addr, "POST", path, &body.to_string()).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// `POST /api/keep`: the switch, and with it on a snapshot of every shell
/// held right then.
async fn keep(addr: &str, on: bool) -> Value {
    let (status, body) = post(addr, "/api/keep", json!({ "on": on })).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn kept_list(addr: &str) -> Value {
    let (status, body) = http(addr, "GET", "/api/terms/kept", "").await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn offered(list: &Value, id: &str) -> Option<Value> {
    list["kept"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == id)
        .cloned()
}

async fn until_offered(addr: &str, id: &str) -> Value {
    for _ in 0..300 {
        if let Some(k) = offered(&kept_list(addr).await, id) {
            return k;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gave up waiting for {id} to be offered");
}

/// A marker on the shell's screen as its own output: typed with a quote
/// pair inside it, so the terminal's echo of the keys is not the marker.
async fn mark(c: &Client, marker: &str) {
    let (head, tail) = marker.split_at(1);
    type_until(c, &format!("echo {head}''{tail}"), marker).await;
}

/// a shell with a line of its own on screen, and no socket left on it
async fn shell_with(addr: &str, id: &str, marker: &str) {
    let c = connect(addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, marker).await;
    c.close();
    tokio::time::sleep(Duration::from_millis(200)).await;
}

fn tmux_do(tmux: &Tmux, argv: Vec<String>) -> std::process::Output {
    std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .envs(tmux.env.iter().cloned())
        .output()
        .unwrap()
}

/// what the pane of a session holds right now, empty once it is gone
fn pane(tmux: &Tmux, id: &str) -> String {
    let out = tmux_do(tmux, snapshot_args(&tmux.base, id, HISTORY_LINES));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

async fn until_pane(tmux: &Tmux, id: &str, want: &str) {
    for _ in 0..300 {
        if pane(tmux, id).contains(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gave up waiting for {want:?} in {:?}", pane(tmux, id));
}

/// the machine going down under a shell: the session goes, its record stays
fn crash(tmux: &Tmux, id: &str) {
    tmux_do(tmux, kill_args(&tmux.base, id));
}

fn on_disk(root: &Root, id: &str) -> bool {
    Path::new(&format!("{}/{id}.json", keep_dir(&root.path("config")))).exists()
}

/// A stand-in claude first on the panes' PATH, so a line typed into a
/// restored shell never reaches a real agent.
fn with_stand_in(tmux: &mut Tmux, root: &Root) {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let file = format!("{bin}/claude");
    std::fs::write(&file, "#!/bin/sh\necho \"stand-in claude: $*\"\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (k, v) in tmux.env.iter_mut() {
        if k == "PATH" {
            *v = format!("{bin}:{v}");
        }
    }
}

/// the record a snapshot of a claude shell would have left
fn claude_record(root: &Root, id: &str, session: Option<&str>) {
    let mut rec = json!({
        "id": id,
        "repoId": "app",
        "path": root.path("root/app"),
        "place": "strip",
        "startedAt": now_ms() - 5_000,
        "savedAt": now_ms(),
        "lines": 1,
        "agent": "claude",
    });
    if let Some(session) = session {
        rec["session"] = json!(session);
    }
    write_kept(&root.path("config"), &rec, "what the agent had said\n").unwrap();
}

#[tokio::test]
async fn is_off_until_it_is_asked_for_and_nothing_is_written_while_it_is() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa0";
    assert_eq!(kept_list(&s.addr).await["keeping"], false);
    shell_with(&s.addr, id, "before-keeping").await;
    assert_eq!(keep(&s.addr, false).await, json!({ "keeping": false }));
    crash(&tmux, id);
    assert_eq!(
        kept_list(&s.addr).await,
        json!({ "keeping": false, "kept": [] })
    );
    assert!(!on_disk(&root, id));
}

#[tokio::test]
async fn a_live_shell_is_recorded_but_not_offered_one_whose_session_is_gone_is() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb0";
    assert_eq!(keep(&s.addr, true).await, json!({ "keeping": true }));
    // the switch is the config's own, as `setKeepShells` saves it
    let saved = std::fs::read_to_string(root.path("config/config.json")).unwrap();
    assert!(saved.contains(r#""keepShells": true"#), "{saved}");
    shell_with(&s.addr, id, "marker-kept-shell").await;
    // turning it on takes a snapshot of every shell held right then
    keep(&s.addr, true).await;
    assert!(on_disk(&root, id));
    let live = kept_list(&s.addr).await;
    assert_eq!(live["keeping"], true);
    assert_eq!(offered(&live, id), None);

    let mut events = s.state.events.subscribe();
    crash(&tmux, id);
    let kept = until_offered(&s.addr, id).await;
    assert_eq!(kept["repoId"], "app");
    assert_eq!(kept["place"], "strip");
    assert_eq!(kept["path"], json!(root.path("root/app")));
    assert_eq!(kept["agent"], Value::Null);
    assert!(kept["lines"].as_u64().unwrap() > 0, "{kept}");
    assert!(kept.get("swept").is_none() && kept.get("session").is_none());
    // and every stream hears the list change
    let mut told = false;
    while let Ok(frame) = events.try_recv() {
        let v: Value = serde_json::from_str(&frame).unwrap();
        told |= v["type"] == "kept" && v["kept"][0]["id"] == id;
    }
    assert!(told, "no kept frame named the lost shell");
}

#[tokio::test]
async fn restoring_starts_it_again_under_its_own_name_with_what_it_had_ahead_of_it() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeee0";
    keep(&s.addr, true).await;
    shell_with(&s.addr, id, "marker-restore-me").await;
    keep(&s.addr, true).await;
    crash(&tmux, id);
    until_offered(&s.addr, id).await;

    let body = json!({ "term": id, "cols": 80, "rows": 24 });
    let (status, info) = post(&s.addr, "/api/terms/restore", body.clone()).await;
    assert_eq!(status, 200, "{info}");
    assert_eq!(info["id"], id);
    assert_eq!(info["repoId"], "app");
    assert!(info["restoredAt"].as_i64().unwrap() > 0);
    assert_eq!(info["restoredAt"], info["startedAt"]);
    // it is a live shell now, so it is no longer on offer, and a second
    // restore finds nothing kept under the name
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
    assert!(!on_disk(&root, id));
    let (status, again) = post(&s.addr, "/api/terms/restore", body).await;
    assert_eq!(
        (status, again),
        (404, json!({ "error": "no shell kept under that name" }))
    );

    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    until_text(&c, "marker-restore-me").await;
    assert!(c.text().contains("[restored by canopy]"), "{}", c.text());
    c.close();
}

#[tokio::test]
async fn a_name_nothing_was_kept_under_cannot_be_restored_and_a_live_one_cannot_be_restored_twice()
{
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let gone = json!({ "term": "cccccccccccccccccccccccccccccccc", "cols": 80, "rows": 24 });
    let (status, body) = post(&s.addr, "/api/terms/restore", gone).await;
    assert_eq!(
        (status, body),
        (404, json!({ "error": "no shell kept under that name" }))
    );
    let bad = json!({ "term": 12, "cols": 80, "rows": 24 });
    let (status, body) = post(&s.addr, "/api/terms/restore", bad).await;
    assert_eq!(
        (status, body),
        (400, json!({ "error": "term must be a shell name" }))
    );
    // a record whose shell runs after all, and one whose repo left the scan
    let held = "cccccccccccccccccccccccccccccc01";
    let stray = "cccccccccccccccccccccccccccccc02";
    claude_record(&root, held, None);
    let rec = json!({ "id": stray, "repoId": "elsewhere", "path": "/nowhere", "place": "strip", "startedAt": 1, "savedAt": now_ms(), "lines": 0, "agent": null });
    write_kept(&root.path("config"), &rec, "").unwrap();
    until_offered(&s.addr, held).await;
    let c = connect(&s.addr, &[("term", held), ("attach", "1")]).await;
    assert_eq!(c.closed().await.0, TERM_GONE);
    // a session another canopy made under the name since the list was read
    let name = canopy_core::tmux::session_name(held);
    tmux.run(&["new-session", "-d", "-s", &name, "sleep 600"]);
    let (status, body) = post(&s.addr, "/api/terms/restore", json!({ "term": held })).await;
    assert_eq!(
        (status, body),
        (409, json!({ "error": "that shell is running already" }))
    );
    let (status, body) = post(&s.addr, "/api/terms/restore", json!({ "term": stray })).await;
    assert_eq!(
        (status, body),
        (
            400,
            json!({ "error": "the repo that shell was in is not in the scan: elsewhere" })
        )
    );
    let (status, _) = http(&s.addr, "POST", "/api/terms/restore", "not json").await;
    assert_eq!(status, 500);
}

#[tokio::test]
async fn a_backend_on_plain_ptys_restores_nothing() {
    let root = Root::new();
    let s = serve(&root, None);
    let (status, body) = post(&s.addr, "/api/terms/restore", json!({ "term": ID })).await;
    assert_eq!(
        (status, body),
        (
            400,
            json!({ "error": "this backend holds shells on plain ptys, which nothing outlives" })
        )
    );
    // the switch is saved all the same, and no pass has anything to write
    assert_eq!(keep(&s.addr, true).await, json!({ "keeping": true }));
    assert_eq!(
        kept_list(&s.addr).await,
        json!({ "keeping": true, "kept": [] })
    );
    let (status, body) = post(&s.addr, "/api/keep", json!({ "on": "yes" })).await;
    assert_eq!(
        (status, body),
        (400, json!({ "error": "on must be true or false" }))
    );
}

#[tokio::test]
async fn a_shell_that_had_claude_in_it_comes_back_with_the_continue_typed_into_it() {
    let Some(mut tmux) = Tmux::new() else { return };
    let root = Root::new();
    with_stand_in(&mut tmux, &root);
    let s = serve(&root, Some(&tmux));
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1";
    // writing the record by hand keeps the test off a real agent, which is
    // not what is under test
    claude_record(&root, id, None);
    until_offered(&s.addr, id).await;
    let body = json!({ "term": id, "cols": 80, "rows": 24, "resume": true });
    let (status, info) = post(&s.addr, "/api/terms/restore", body).await;
    assert_eq!(status, 200, "{info}");
    // the line is typed into the shell, with the repo's shell route for
    // claude (the builtin: yolo) on it
    until_pane(
        &tmux,
        id,
        "claude --dangerously-skip-permissions --continue",
    )
    .await;
    assert!(pane(&tmux, id).contains("what the agent had said"));
}

#[tokio::test]
async fn restore_resumes_the_shells_own_session() {
    let Some(mut tmux) = Tmux::new() else { return };
    let root = Root::new();
    with_stand_in(&mut tmux, &root);
    let s = serve(&root, Some(&tmux));
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa2";
    claude_record(&root, id, Some("abc"));
    until_offered(&s.addr, id).await;
    let body = json!({ "term": id, "cols": 80, "rows": 24, "resume": true });
    let (status, info) = post(&s.addr, "/api/terms/restore", body).await;
    assert_eq!(status, 200, "{info}");
    until_pane(
        &tmux,
        id,
        "claude --dangerously-skip-permissions --resume abc",
    )
    .await;
    assert!(!pane(&tmux, id).contains("--continue"));
}

#[tokio::test]
async fn a_kept_shell_can_be_forgotten_instead() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "ddddddddddddddddddddddddddddddd0";
    keep(&s.addr, true).await;
    shell_with(&s.addr, id, "marker-forget-me").await;
    keep(&s.addr, true).await;
    crash(&tmux, id);
    until_offered(&s.addr, id).await;

    let path = format!("/api/terms/kept?term={id}");
    let (status, body) = http(&s.addr, "DELETE", &path, "").await;
    assert_eq!((status, body.as_str()), (200, r#"{"ok":true}"#));
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
    assert!(!on_disk(&root, id));
    let (status, body) = http(&s.addr, "DELETE", &path, "").await;
    assert_eq!(
        (status, body.as_str()),
        (404, r#"{"error":"no shell kept under that name"}"#)
    );
}

#[tokio::test]
async fn a_window_that_still_names_a_lost_shell_does_not_start_a_new_one_under_its_name() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "ddddddddddddddddddddddddddddddd1";
    keep(&s.addr, true).await;
    shell_with(&s.addr, id, "marker-still-named").await;
    keep(&s.addr, true).await;
    crash(&tmux, id);
    until_offered(&s.addr, id).await;

    // a reloaded ?view=shell&term= window: its first socket does not ask to
    // rejoin
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    assert_eq!(
        c.closed().await,
        (TERM_GONE, "that shell is gone".to_string())
    );
    keep(&s.addr, true).await;
    let kept = offered(&kept_list(&s.addr).await, id).unwrap();
    assert!(kept["lines"].as_u64().unwrap() > 0);
    assert_eq!(pane(&tmux, id), "");
}

#[tokio::test]
async fn a_record_past_its_days_is_deleted_as_the_list_is_read() {
    let root = Root::new();
    let s = serve(&root, None);
    let day = 24 * 60 * 60 * 1000;
    let old = "99999999999999999999999999999990";
    let swept = "99999999999999999999999999999991";
    let record = |id: &str, age: i64, swept: bool| {
        let mut rec = json!({ "id": id, "repoId": "app", "path": root.path("root/app"), "place": "strip", "startedAt": 1, "savedAt": now_ms() - age, "lines": 1, "agent": null });
        if swept {
            rec["swept"] = json!(true);
        }
        write_kept(&root.path("config"), &rec, "a line\n").unwrap();
    };
    // a lost shell's record lasts a week, a swept one two
    record(old, 8 * day, false);
    record(swept, 8 * day, true);
    let list = kept_list(&s.addr).await;
    assert_eq!(offered(&list, old), None);
    assert!(offered(&list, swept).is_some());
    assert!(!on_disk(&root, old) && on_disk(&root, swept));
    assert!(!Path::new(&format!("{}/{old}.txt", keep_dir(&root.path("config")))).exists());
}

#[tokio::test]
async fn a_swept_shell_is_kept_with_keep_shells_off_and_offered_for_restore() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "fffffffffffffffffffffffffffffff0";
    keep(&s.addr, false).await;
    shell_with(&s.addr, id, "marker-swept-shell").await;
    assert_eq!(
        s.terms.sweep_shell(&s.state, id, None).await,
        SweepEnd::Ended
    );
    // the session is gone and the record it left is on offer, marked swept
    assert_eq!(pane(&tmux, id), "");
    let kept = offered(&kept_list(&s.addr).await, id).unwrap();
    assert_eq!(kept["swept"], true);
    assert!(kept["lines"].as_u64().unwrap() > 0);
    // and a pass with the switch off leaves it where it is
    keep(&s.addr, false).await;
    assert_eq!(
        offered(&kept_list(&s.addr).await, id).unwrap()["swept"],
        true
    );

    let body = json!({ "term": id, "cols": 80, "rows": 24 });
    let (status, info) = post(&s.addr, "/api/terms/restore", body).await;
    assert_eq!(status, 200, "{info}");
    until_pane(&tmux, id, "marker-swept-shell").await;
}

#[tokio::test]
async fn a_swept_shell_with_a_browser_still_on_it_keeps_its_record_when_the_client_goes() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "fffffffffffffffffffffffffffffff1";
    keep(&s.addr, false).await;
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, "marker-swept-watched").await;
    // typed a moment ago, so only a keystroke from here on counts
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        s.terms.sweep_shell(&s.state, id, None).await,
        SweepEnd::Ended
    );
    // the attached client exits 0 as its session ends, which for a plain
    // end is what forgets the record
    assert_eq!(c.closed().await.0, 1000);
    tokio::time::sleep(Duration::from_millis(500)).await;
    keep(&s.addr, false).await;
    assert_eq!(
        offered(&kept_list(&s.addr).await, id).unwrap()["swept"],
        true
    );
}

#[tokio::test]
async fn a_keep_end_of_a_shell_tmux_does_not_hold_kills_nothing_and_says_so() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let how = s
        .terms
        .sweep_shell(&s.state, "fffffffffffffffffffffffffffffff2", None)
        .await;
    assert_eq!(how, SweepEnd::Unkept);
}

#[tokio::test]
async fn a_keep_end_whose_snapshot_cannot_be_written_kills_nothing_and_says_so() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "fffffffffffffffffffffffffffffff3";
    keep(&s.addr, false).await;
    shell_with(&s.addr, id, "marker-unwritable").await;
    // a folder where the record goes: the write fails, on any machine and
    // as any user
    let blocker = format!("{}/{id}.json", keep_dir(&root.path("config")));
    std::fs::create_dir_all(&blocker).unwrap();
    assert_eq!(
        s.terms.sweep_shell(&s.state, id, None).await,
        SweepEnd::Unkept
    );
    // the session is still there, with what it had, and listed again
    let held = pane(&tmux, id);
    assert!(held.contains("marker-unwritable"), "{held:?}");
    assert_eq!(ids(&terms_on(&s.addr).await), [id]);
    std::fs::remove_dir_all(&blocker).unwrap();
    assert_eq!(delete(&s.addr, id).await, 200);
}

// src/server/keep-sweep.test.ts, the three that need no registry: here the
// pass's lock is held while the keystroke lands, where the Bun server's test
// races the snapshot
#[tokio::test]
async fn a_shell_typed_into_while_the_sweep_keeps_it_stays_and_its_swept_record_goes() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "dddddddddddddddddddddddddddddd07";
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, "marker-typed").await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    // the sweep starts on it, and a keystroke lands while it keeps it
    let pass = s.terms.keeping.lock().await;
    let (terms, state) = (s.terms.clone(), s.state.clone());
    let started = now_ms();
    let how = tokio::spawn(async move { terms.sweep_shell(&state, id, None).await });
    until(
        || lock(&s.terms.live).get(id).is_some_and(|l| l.ending()),
        "the sweep to take the shell",
    )
    .await;
    c.send("x");
    until(
        || {
            lock(&s.terms.live)
                .get(id)
                .is_some_and(|l| l.last_input.is_some_and(|at| at >= started))
        },
        "the keystroke to land",
    )
    .await;
    drop(pass);
    assert_eq!(how.await.unwrap(), SweepEnd::InUse);
    assert_eq!(ids(&terms_on(&s.addr).await), [id]);
    assert!(!on_disk(&root, id));
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
    c.close();
    assert_eq!(delete(&s.addr, id).await, 200);
}

#[tokio::test]
async fn a_keystroke_after_the_plan_read_the_shell_and_before_the_close_keeps_it() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "dddddddddddddddddddddddddddddd08";
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, "marker-window").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    // the plan read the shell here; a keystroke lands before the close
    let seen = now_ms();
    tokio::time::sleep(Duration::from_millis(20)).await;
    c.send("x");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        s.terms.sweep_shell(&s.state, id, Some(seen)).await,
        SweepEnd::InUse
    );
    assert_eq!(ids(&terms_on(&s.addr).await), [id]);
    assert!(!on_disk(&root, id));
    c.close();
    assert_eq!(delete(&s.addr, id).await, 200);
}

#[tokio::test]
async fn a_plain_end_during_a_keep_end_waits_for_it_then_forgets_the_record() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "dddddddddddddddddddddddddddddd02";
    shell_with(&s.addr, id, "marker-race").await;
    let order = Arc::new(Mutex::new(Vec::<&str>::new()));
    // the sweep's end first, then the user's while it is still keeping
    let pass = s.terms.keeping.lock().await;
    let (terms, state, o) = (s.terms.clone(), s.state.clone(), order.clone());
    let kept = tokio::spawn(async move {
        let how = terms.sweep_shell(&state, id, None).await;
        lock(&o).push("keep");
        how
    });
    until(
        || lock(&s.terms.live).get(id).is_some_and(|l| l.ending()),
        "the sweep to take the shell",
    )
    .await;
    let (addr, o) = (s.addr.clone(), order.clone());
    let plain = tokio::spawn(async move {
        let status = delete(&addr, id).await;
        lock(&o).push("plain");
        status
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(lock(&order).is_empty());
    drop(pass);
    assert_eq!(kept.await.unwrap(), SweepEnd::Ended);
    assert_eq!(plain.await.unwrap(), 200);
    assert_eq!(*lock(&order), ["keep", "plain"]);
    // the user's end wins: no record on disk, none on offer
    assert!(!on_disk(&root, id));
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
}

#[tokio::test]
async fn with_a_broker_set_a_registry_card_names_the_saved_session_and_sweep_keeps_it() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve_with(
        &root,
        Some(&tmux),
        Opts {
            chan: true,
            ..Opts::default()
        },
    );
    let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb1";
    let session = "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let broker_addr = listener.local_addr().unwrap();
    let card = json!({
        "id": "broker-card",
        "node": "loopback",
        "state": "idle",
        "seenAt": 1,
        "harness": "claude",
        "session": session,
        "where": { "canopy": { "backend": "here", "term": id } }
    });
    let broker_app = axum::Router::new().route(
        "/v1/agents",
        axum::routing::get(move || {
            let card = card.clone();
            async move { axum::Json(json!([card])) }
        }),
    );
    let broker_server = tokio::spawn(async move {
        axum::serve(listener, broker_app).await.unwrap();
    });
    let broker = crate::broker::Broker::new(Some(crate::broker::BrokerConfig {
        url: format!("http://{broker_addr}"),
        identity: "human".into(),
        bot: "canopy".into(),
        channel: "canopy".into(),
    }));
    s.state
        .registry
        .relist(&broker, &s.state.events)
        .await
        .unwrap();
    assert_eq!(s.state.registry.list().len(), 1);
    keep(&s.addr, true).await;
    shell_with(&s.addr, id, "marker-with-a-broker").await;
    keep(&s.addr, true).await;
    let record =
        std::fs::read_to_string(format!("{}/{id}.json", keep_dir(&root.path("config")))).unwrap();
    let record: Value = serde_json::from_str(&record).unwrap();
    assert_eq!(record["session"], session);
    assert_eq!(
        s.terms.sweep_shell(&s.state, id, None).await,
        SweepEnd::Ended
    );
    let kept = offered(&kept_list(&s.addr).await, id).unwrap();
    assert_eq!(kept["session"], session);
    assert_eq!(kept["swept"], true);
    assert_eq!(pane(&tmux, id), "");
    broker_server.abort();
}

// These three take the tmux server down, which the Bun server's tests keep
// for the end of the file; here each has a tmux server of its own.
#[tokio::test]
async fn the_tmux_server_going_out_from_under_canopy_is_not_a_shell_exiting_so_the_records_stay() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "ccccccccccccccccccccccccccccccc1";
    keep(&s.addr, true).await;
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, "marker-container-went").await;
    keep(&s.addr, true).await;
    // the shells container restarting under a canopy that is still up, with
    // a browser still on the shell: every client exits at once, and none of
    // those is the shell exiting
    tmux.run(&["kill-server"]);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    until_offered(&s.addr, id).await;
    c.close();
}

#[tokio::test]
async fn exiting_the_last_shell_on_the_server_forgets_it_though_the_server_exits_with_it() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "ccccccccccccccccccccccccccccccc2";
    keep(&s.addr, true).await;
    let c = connect(&s.addr, &[("term", id), ("place", "strip")]).await;
    mark(&c, "marker-last-shell").await;
    keep(&s.addr, true).await;
    assert!(on_disk(&root, id));
    c.send("exit\n");
    assert_eq!(c.closed().await.0, 1000);
    assert!(lock(&c.frames).contains(&r#"{"exit":0}"#.to_string()));
    for _ in 0..300 {
        if !on_disk(&root, id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
    // and it stays forgotten through the next pass
    keep(&s.addr, true).await;
    assert_eq!(offered(&kept_list(&s.addr).await, id), None);
    assert!(!on_disk(&root, id));
}

#[tokio::test]
async fn a_pass_that_cannot_reach_tmux_leaves_the_last_good_record_alone() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "ccccccccccccccccccccccccccccccc3";
    keep(&s.addr, true).await;
    // no socket stays on it, so nothing hears the server go
    shell_with(&s.addr, id, "marker-good-record").await;
    keep(&s.addr, true).await;
    tmux.run(&["kill-server"]);
    // the shells container restarting under a canopy that stays up, then
    // the next pass
    keep(&s.addr, true).await;
    let kept = until_offered(&s.addr, id).await;
    assert!(kept["lines"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn the_sweep_reads_a_shells_output_time_from_its_tmux_session() {
    let Some(tmux) = Tmux::new() else { return };
    let root = Root::new();
    let s = serve(&root, Some(&tmux));
    let id = "fffffffffffffffffffffffffffffff9";
    shell_with(&s.addr, id, "marker-sweep-facts").await;
    let shells = s
        .terms
        .sweep_shells(&s.state)
        .await
        .expect("tmux holds a session, so the shells can be read");
    let shell = shells
        .iter()
        .find(|sh| sh["id"] == id)
        .expect("the shell is in the facts");
    // tmux keeps activity in whole seconds under the session's name; the
    // start is the server's own milliseconds, which a missed lookup returned
    let out = shell["lastOutput"].as_i64().unwrap();
    assert_eq!(out % 1000, 0, "{shell}");
    assert!(
        out + 1000 >= shell["startedAt"].as_i64().unwrap(),
        "{shell}"
    );
    // no card names it, so the pane's command goes to the planner
    assert_eq!(shell["agent"], Value::Null, "{shell}");
    assert!(
        shell["command"].as_str().is_some_and(|c| !c.is_empty()),
        "{shell}"
    );
}
