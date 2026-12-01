//! `src/core/runlog.test.ts`, case by case. The TypeScript's spies on
//! `writeSync`, `openSync` and `rmSync` are the `faults` stand-ins here.

use super::*;
use crate::runtypes::{RunEquip, RunSide};
use std::sync::atomic::AtomicI64;

const NONE: &[Secret] = &[];

fn token() -> String {
    format!("cnp_coordinator_{}", "a".repeat(43))
}

/// `run(over)`: the TS test's run with fields laid over it.
fn run_with(over: Value) -> Run {
    let mut base = json!({
        "id": "ab12cd34", "repoId": "repo", "action": "ask", "verb": "Ask", "progress": "",
        "expectsChange": false, "chat": false, "harness": "claude", "note": "note",
        "status": "done", "startedAt": 1000, "endedAt": 5000, "steps": [], "prompt": null,
        "result": {"text": "done", "costUsd": 0.42, "durationMs": 4000, "turns": 1}
    });
    if let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) {
        for (k, v) in o {
            if v.is_null() && k != "prompt" {
                b.remove(k);
            } else {
                b.insert(k.clone(), v.clone());
            }
        }
    }
    serde_json::from_value(base).unwrap()
}

fn run() -> Run {
    run_with(json!({}))
}

fn mode(path: &str) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The gzipped wire's lines as JSON.
fn wire(folder: &str) -> Vec<Value> {
    let f = File::open(join(folder, WIRE_GZ)).unwrap();
    let mut text = String::new();
    flate2::read::GzDecoder::new(f)
        .read_to_string(&mut text)
        .unwrap();
    text.split('\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn quiet() -> OnError {
    Arc::new(|_| {})
}

fn collect() -> (OnError, Arc<Mutex<Vec<String>>>) {
    let errors = Arc::new(Mutex::new(vec![]));
    let e = errors.clone();
    (Arc::new(move |why| e.lock().unwrap().push(why)), errors)
}

fn clock(start: i64) -> Clock {
    let n = Arc::new(AtomicI64::new(start));
    Arc::new(move || n.fetch_add(1, Ordering::SeqCst))
}

fn fixed(at: i64) -> Clock {
    Arc::new(move || at)
}

fn init(dir: &str, value: &Run) -> RunLogInit {
    RunLogInit::new(dir, value, quiet())
}

fn open(dir: &str, value: &Run) -> RunLog {
    RunLog::new(init(dir, value)).unwrap()
}

fn s(name: &str, value: &str) -> Secret {
    Secret::new(name, value)
}

fn root() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn path(root: &tempfile::TempDir, name: &str) -> String {
    join(&root.path().to_string_lossy(), name)
}

fn write(path: &str, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn start_line(id: &str, repo: &str) -> String {
    format!(
        "{}\n",
        json!({"canopy": "start", "at": 5, "run": id, "repo": repo, "action": "ask", "harness": "codex", "argv": []})
    )
}

fn logger(dir: &str, applied: &str, env: Vec<(&str, &str)>) -> DiskRunLogger {
    let env: Vec<(String, Option<String>)> = env
        .into_iter()
        .map(|(k, v)| (k.to_string(), Some(v.to_string())))
        .collect();
    DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(dir.into()),
        env: Some(Arc::new(move || env.clone())),
        applied_file: Some(applied.into()),
        ..Default::default()
    })
}

fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn ids(heads: &[KeptRunHead]) -> Vec<String> {
    let mut v: Vec<String> = heads.iter().map(|h| h.id.clone()).collect();
    v.sort();
    v
}

fn branch(origin: &str) -> Value {
    json!({"name": "run/work", "target": "main", "base": "base", "dir": "/owned", "state": "ready", "origin": origin})
}

fn privacy(secrets: &[Secret]) -> RunLogPrivacy {
    RunLogPrivacy {
        secrets: secrets.to_vec(),
        credentials: secrets.to_vec(),
    }
}

fn no_hint(_: &str) -> Option<RecoveryHint> {
    None
}

fn kept_json(dir: &str, id: &str) -> Value {
    read_kept_run(dir, id).unwrap().to_json()
}

#[test]
fn wire_directions_are_ordered_and_redacted_before_writing_then_settle_is_once_only() {
    let root = root();
    let dir = path(&root, "ordered");
    let mut i = init(&dir, &run());
    i.argv = vec!["claude".into(), "--mcp-config=/private/config".into()];
    i.secrets = vec![s("CANOPY_TOKEN", &token())];
    i.now = Some(clock(10));
    let log = RunLog::new(i).unwrap();
    log.wire(WireDir::Out, &json!({"token": token()}).to_string());
    log.wire(WireDir::In, "hello");
    let value = run_with(json!({"note": token(), "session": "session"}));
    log.settle(&value);
    log.settle(&run_with(json!({"status": "failed"})));
    assert_eq!(
        wire(&log.folder),
        vec![
            json!({"canopy": "start", "at": 10, "run": value.id, "repo": "repo", "action": "ask", "harness": "claude", "argv": ["claude", "--mcp-config=<redacted:mcp-config>"]}),
            // the out line reads the clock too (11), for its tick, which 1 ms is too soon for
            json!({"token": "<redacted:CANOPY_TOKEN>"}),
            json!({"canopy": "in", "at": 12, "line": "hello"}),
            json!({"canopy": "end", "at": 13, "status": "done"}),
        ]
    );
    let kept = read_kept_run(&dir, &value.id).unwrap();
    assert!(kept.kept);
    assert_eq!(kept.note, "<redacted:CANOPY_TOKEN>");
    assert_eq!(kept.session.as_deref(), Some("session"));
    assert_eq!(kept.status, RunStatus::Done);
    assert_eq!(list_kept(&dir), vec![head_of(&value).unwrap()]);
    assert!(!exists(&join(&log.folder, WIRE)));
}

#[test]
fn kept_run_records_accept_antigravity_as_a_harness() {
    let root = root();
    let dir = path(&root, "antigravity");
    let value = run_with(json!({"id": "agy-run", "harness": "antigravity"}));
    open(&dir, &value).settle(&value);
    assert_eq!(
        read_kept_run(&dir, &value.id).unwrap().harness,
        "antigravity"
    );
    assert_eq!(list_kept(&dir)[0].harness, "antigravity");
}

#[test]
fn an_out_line_after_a_quiet_spell_is_stamped_by_a_tick_and_read_wire_reads_the_wire_plain_or_gzipped()
 {
    let root = root();
    let dir = path(&root, "ticks");
    let times = [
        100,
        100 + WIRE_TICK - 1,
        100 + WIRE_TICK + 50,
        100 + WIRE_TICK + 60,
        100 + 3 * WIRE_TICK,
        100 + 3 * WIRE_TICK + 10,
    ];
    let i = Arc::new(AtomicU64::new(0));
    let mut init = init(&dir, &run_with(json!({"id": "ticks"})));
    init.now = Some(Arc::new(move || {
        let n = i.fetch_add(1, Ordering::SeqCst) as usize;
        times[n.min(times.len() - 1)]
    }));
    let log = RunLog::new(init).unwrap();
    log.wire(WireDir::Out, r#"{"n":1}"#);
    log.wire(WireDir::Out, r#"{"n":2}"#);
    log.wire(WireDir::In, "x");
    log.wire(WireDir::Out, r#"{"n":3}"#);
    // plain while the run is going
    let plain: Vec<Value> = read_wire(&dir, "ticks")
        .unwrap()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(plain[0]["canopy"], "start");
    assert_eq!(plain[0]["at"], 100);
    assert_eq!(
        plain[1..],
        [
            json!({"n": 1}),
            json!({"canopy": "tick", "at": 100 + WIRE_TICK + 50}),
            json!({"n": 2}),
            json!({"canopy": "in", "at": 100 + WIRE_TICK + 60, "line": "x"}),
            json!({"canopy": "tick", "at": 100 + 3 * WIRE_TICK}),
            json!({"n": 3}),
        ]
    );
    log.settle(&run_with(json!({"id": "ticks"})));
    let kept = read_wire(&dir, "ticks").unwrap();
    assert_eq!(kept.len(), 8);
    let last: Value = serde_json::from_str(kept.last().unwrap()).unwrap();
    assert_eq!(last["canopy"], "end");
    assert_eq!(last["status"], "done");
    assert!(read_wire(&dir, "missing").is_none());
    assert!(read_wire(&dir, "../ticks").is_none());
}

#[test]
fn existing_folders_and_files_become_private_and_every_output_is_private() {
    let root = root();
    let dir = path(&root, "modes");
    let folder = join(&dir, "r1");
    std::fs::create_dir_all(&folder).unwrap();
    chmod(&dir, 0o755).unwrap();
    chmod(&folder, 0o755).unwrap();
    write(&join(&folder, WIRE), "");
    chmod(&join(&folder, WIRE), 0o666).unwrap();
    let value = run_with(json!({"id": "r1"}));
    let log = open(&dir, &value);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&folder), 0o700);
    assert_eq!(mode(&join(&folder, WIRE)), 0o600);
    log.settle(&value);
    for p in [
        join(&folder, WIRE_GZ),
        join(&folder, RUN_FILE),
        join(&dir, INDEX),
    ] {
        assert_eq!(mode(&p), 0o600, "{p}");
    }
}

#[test]
fn cut_closes_wire_at_the_configured_byte_boundary_but_still_settles_snapshot_and_gzip() {
    assert_eq!(RUN_LOG_MAX, 50 * 1024 * 1024);
    let root = root();
    let dir = path(&root, "cut");
    let mut i = init(&dir, &run());
    i.max = Some(300);
    let log = RunLog::new(i).unwrap();
    for n in 0..20 {
        log.wire(
            WireDir::Out,
            &json!({"i": n, "pad": "x".repeat(60)}).to_string(),
        );
    }
    log.settle(&run());
    let lines = wire(&log.folder);
    let last = lines.last().unwrap();
    assert_eq!(last["canopy"], "cut");
    assert!(last["bytes"].is_number());
    assert!(!lines.iter().any(|l| l["canopy"] == "end"));
    assert!(lines.len() < 20);
    assert_eq!(
        read_kept_run(&dir, &run().id).unwrap().status,
        RunStatus::Done
    );
}

#[test]
fn concurrent_settles_retain_every_index_entry_and_preserve_limited_status_and_branch_origin() {
    let root = root();
    let dir = path(&root, "concurrent");
    let values: Vec<Run> = (0..12)
        .map(|i| {
            if i == 0 {
                run_with(json!({"id": "r0", "status": "limited", "branch": branch("origin")}))
            } else {
                run_with(json!({"id": format!("r{i}")}))
            }
        })
        .collect();
    std::thread::scope(|scope| {
        for value in &values {
            let dir = dir.clone();
            scope.spawn(move || open(&dir, value).settle(value));
        }
    });
    let mut want: Vec<String> = values.iter().map(|v| v.id.clone()).collect();
    want.sort();
    assert_eq!(ids(&list_kept(&dir)), want);
    assert_eq!(
        read_kept_run(&dir, "r0").unwrap().status,
        RunStatus::Limited
    );
    let head = list_kept(&dir).into_iter().find(|h| h.id == "r0").unwrap();
    assert_eq!(head.status, RunStatus::Limited);
    assert_eq!(head.origin.as_deref(), Some("origin"));
}

#[test]
fn open_and_later_snapshot_write_failures_report_once_without_changing_the_run_or_rejecting_settle()
{
    let root = root();
    let bad = path(&root, "not-dir");
    write(&bad, "file");
    let (on_error, errors) = collect();
    let l = logger(&bad, &path(&root, "absent-applied"), vec![]);
    assert!(l.open(&run(), &[], &[], on_error.clone()).is_none());
    assert_eq!(errors.lock().unwrap().len(), 1);
    let dir = path(&root, "write-failure");
    let mut i = init(&dir, &run());
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    std::fs::create_dir(join(&log.folder, RUN_FILE)).unwrap();
    let value = run();
    log.settle(&value);
    log.settle(&value);
    log.wire(WireDir::Out, "later");
    assert_eq!(errors.lock().unwrap().len(), 2);
    assert_eq!(value.status, RunStatus::Done);
}

#[test]
fn applied_names_refresh_between_opens_and_environment_values_are_read_from_fake_sources() {
    let root = root();
    let dir = path(&root, "applied");
    let file = path(&root, "fake-applied.json");
    write(&file, &json!({"sink": {"FIRST": "stamp"}}).to_string());
    let l = logger(
        &dir,
        &file,
        vec![("FIRST", "first-secret"), ("SECOND", "second-secret")],
    );
    l.refresh();
    let a = l
        .open(&run_with(json!({"id": "a"})), &[], &[], quiet())
        .unwrap();
    a.wire(WireDir::Out, &json!({"value": "first-secret"}).to_string());
    a.settle(&run_with(json!({"id": "a"})));
    write(&file, &json!({"sink": {"SECOND": "stamp"}}).to_string());
    l.refresh();
    let b = l
        .open(&run_with(json!({"id": "b"})), &[], &[], quiet())
        .unwrap();
    b.wire(WireDir::Out, &json!({"value": "second-secret"}).to_string());
    b.settle(&run_with(json!({"id": "b"})));
    assert_eq!(wire(&a.folder)[1], json!({"value": "<redacted:FIRST>"}));
    assert_eq!(wire(&b.folder)[1], json!({"value": "<redacted:SECOND>"}));
}

#[test]
fn invalid_ids_are_refused_before_paths_and_torn_or_structurally_invalid_snapshots_read_null() {
    let root = root();
    let dir = path(&root, "invalid");
    let long = "a".repeat(65);
    for id in ["../escape", "a/b", "a b", "", long.as_str()] {
        assert!(!is_run_id(id));
        assert!(read_kept_run(&dir, id).is_none());
        assert!(!drop_kept(&dir, id));
        let mut i = init(&dir, &run());
        i.id = id.into();
        assert!(RunLog::new(i).is_err());
    }
    std::fs::create_dir_all(join(&dir, "torn")).unwrap();
    let mut other = run().to_json();
    other["id"] = json!("other");
    let mut bad_step = run().to_json();
    bad_step["id"] = json!("torn");
    bad_step["steps"] = json!([{"kind": "tool", "tool": 1}]);
    for text in [
        "{".to_string(),
        json!({"id": "torn", "status": "done"}).to_string(),
        other.to_string(),
        bad_step.to_string(),
    ] {
        write(&join(&dir, "torn/run.json"), &text);
        assert!(read_kept_run(&dir, "torn").is_none(), "{text}");
    }
}

#[test]
fn listing_repairs_missing_malformed_and_stale_indexes_from_safe_folders() {
    let root = root();
    let dir = path(&root, "index");
    for id in ["one", "two"] {
        let v = run_with(json!({"id": id}));
        open(&dir, &v).settle(&v);
    }
    write(&join(&dir, INDEX), "not JSON");
    assert_eq!(ids(&list_kept(&dir)), ["one", "two"]);
    std::fs::remove_dir_all(join(&dir, "two")).unwrap();
    assert_eq!(ids(&list_kept(&dir)), ["one"]);
    std::fs::remove_file(join(&dir, INDEX)).unwrap();
    assert_eq!(ids(&rebuild_index(&dir)), ["one"]);
}

#[test]
fn symlink_roots_folders_and_data_files_never_expose_or_mutate_unrelated_data() {
    let root = root();
    let outside = path(&root, "outside");
    std::fs::create_dir(&outside).unwrap();
    let snap = run_with(json!({"id": "linked"})).to_json().to_string();
    write(&join(&outside, RUN_FILE), &snap);
    let dir = path(&root, "links");
    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(&outside, join(&dir, "linked")).unwrap();
    assert!(read_kept_run(&dir, "linked").is_none());
    assert!(!drop_kept(&dir, "linked"));
    assert_eq!(list_kept(&dir), vec![]);
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(NONE), 1),
        Vec::<String>::new()
    );
    assert!(RunLog::new(init(&dir, &run_with(json!({"id": "linked"})))).is_err());
    std::fs::create_dir(join(&dir, "filelink")).unwrap();
    std::os::unix::fs::symlink(join(&outside, RUN_FILE), join(&dir, "filelink/run.json")).unwrap();
    assert!(read_kept_run(&dir, "filelink").is_none());
    std::os::unix::fs::symlink(&outside, path(&root, "rootlink")).unwrap();
    assert_eq!(list_kept(&path(&root, "rootlink")), vec![]);
    assert_eq!(
        std::fs::read_to_string(join(&outside, RUN_FILE)).unwrap(),
        snap
    );
}

#[test]
fn pruning_protects_live_run_ids_and_origins_and_keeps_the_exact_retention_boundary() {
    let root = root();
    let dir = path(&root, "prune");
    for (id, ended, origin) in [
        ("old", 8999, ""),
        ("boundary", 9000, ""),
        ("live", 1, ""),
        ("branch", 1, "origin"),
    ] {
        let mut over = json!({"id": id, "endedAt": ended});
        if !origin.is_empty() {
            over["branch"] = json!({"name": "run/work", "target": "main", "base": "b", "dir": "/owned", "state": "ready", "origin": origin});
        }
        let v = run_with(over);
        open(&dir, &v).settle(&v);
    }
    let live: HashSet<String> = ["live", "origin"].iter().map(|s| s.to_string()).collect();
    assert_eq!(
        prune_kept(&dir, 1000.0, &live, 10000),
        Pruned {
            removed: vec!["old".into()],
            kept: 3
        }
    );
    assert!(drop_kept(&dir, "boundary"));
    assert!(!drop_kept(&dir, "boundary"));
}

#[test]
fn restart_closes_unfinished_wires_head_only_preserves_settled_snapshots_and_respects_a_cut() {
    let root = root();
    let dir = path(&root, "restart");
    for id in ["head", "cut", "settled"] {
        std::fs::create_dir_all(join(&dir, id)).unwrap();
        let tail = if id == "cut" {
            "{\"canopy\":\"cut\",\"at\":6,\"bytes\":10}\n"
        } else {
            "{\"method\":\"notice\"}\n"
        };
        write(
            &join(&dir, &format!("{id}/{WIRE}")),
            &(start_line(id, "repo") + tail),
        );
    }
    write(
        &join(&dir, "settled/run.json"),
        &run_with(json!({"id": "settled", "status": "limited"}))
            .to_json()
            .to_string(),
    );
    let hint = |id: &str| {
        (id == "head").then(|| RecoveryHint {
            verb: Some("Ask".into()),
            note: Some("recovered".into()),
            ..Default::default()
        })
    };
    let mut closed = close_open(&dir, &hint, &privacy(NONE), 77);
    closed.sort();
    assert_eq!(closed, ["cut", "head", "settled"]);
    let head = read_kept_run(&dir, "head").unwrap();
    assert_eq!(
        (
            head.id.as_str(),
            head.status,
            head.started_at,
            head.ended_at,
            head.note.as_str(),
            head.kept
        ),
        ("head", RunStatus::Stopped, 5, Some(77), "recovered", true)
    );
    let settled = read_kept_run(&dir, "settled").unwrap();
    assert_eq!(
        (settled.status, settled.ended_at),
        (RunStatus::Limited, Some(5000))
    );
    assert_eq!(
        wire(&join(&dir, "head")).last().unwrap(),
        &json!({"canopy": "end", "at": 77, "status": "stopped"})
    );
    assert_eq!(wire(&join(&dir, "cut")).last().unwrap()["canopy"], "cut");
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(NONE), 78),
        Vec::<String>::new()
    );
}

#[test]
fn typed_routing_and_fixed_metadata_survive_short_numeric_and_quote_context_values_while_payloads_redact()
 {
    let root = root();
    for (id, value) in [("letter", "a"), ("digit", "1"), ("quote", "\"")] {
        let dir = path(&root, id);
        let current = run_with(
            json!({"id": id, "note": format!("{id} {value}"), "result": {"text": value, "durationMs": 1, "turns": 1}}),
        );
        let l = DiskRunLogger::new(DiskRunLoggerOpts {
            dir: Some(dir.clone()),
            env: Some(Arc::new(Vec::new)),
            applied_file: Some(path(&root, "no-applied")),
            now: Some(fixed(10)),
            ..Default::default()
        });
        let log = l
            .open(
                &current,
                &[],
                &env(&[
                    ("CANOPY_RUN", id),
                    ("CANOPY_REPO", "repo"),
                    ("CANOPY_SHORT", value),
                ]),
                quiet(),
            )
            .expect("context values must not disable recording");
        let mut payload = Map::new();
        payload.insert(value.into(), json!(value));
        log.wire(WireDir::Out, &Value::Object(payload).to_string());
        log.settle(&current);
        let kept = kept_json(&dir, id);
        assert_eq!(kept["id"], id);
        assert_eq!(kept["repoId"], "repo");
        assert_eq!(kept["harness"], "claude");
        assert_eq!(kept["status"], "done");
        assert_eq!(kept["startedAt"], 1000);
        assert_eq!(
            kept["result"],
            json!({"text": "<redacted:CANOPY_SHORT>", "durationMs": 1, "turns": 1})
        );
        assert_eq!(
            kept["note"],
            "<redacted:CANOPY_RUN> <redacted:CANOPY_SHORT>"
        );
        assert_eq!(
            wire(&log.folder)[1],
            json!({"<redacted:CANOPY_SHORT>": "<redacted:CANOPY_SHORT>"})
        );
    }
}

#[test]
fn a_dev_servers_loopback_switch_leaves_the_transcript_running_and_its_digits_alone() {
    let root = root();
    let dir = path(&root, "loopback");
    let current = run_with(json!({"id": "loopback", "note": "port 1 of 1"}));
    // the server hands it in twice: from the run's env and as a retained secret
    let l = DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(dir.clone()),
        env: Some(Arc::new(Vec::new)),
        applied_file: Some(path(&root, "no-applied")),
        now: Some(fixed(10)),
        retained_secrets: vec![s("CANOPY_LOOPBACK_AUTH", "1")],
        ..Default::default()
    });
    let log = l
        .open(
            &current,
            &[],
            &env(&[
                ("CANOPY_RUN", "loopback"),
                ("CANOPY_REPO", "repo"),
                ("CANOPY_LOOPBACK_AUTH", "1"),
            ]),
            quiet(),
        )
        .expect("the switch must not stop recording");
    log.settle(&current);
    assert_eq!(read_kept_run(&dir, "loopback").unwrap().note, "port 1 of 1");
}

#[test]
fn credential_collisions_in_required_routing_and_numeric_facts_fail_closed_once() {
    let root = root();
    let dir = path(&root, "credential-collision");
    let (on_error, errors) = collect();
    let mut l = logger(
        &dir,
        &path(&root, "no-applied"),
        vec![("CANOPY_TOKEN", "identity")],
    );
    l.now = Some(fixed(7));
    assert!(
        l.open(
            &run_with(json!({"id": "identity"})),
            &[],
            &[],
            on_error.clone()
        )
        .is_none()
    );
    assert!(!exists(&join(&dir, "identity")));
    assert_eq!(errors.lock().unwrap().len(), 1);
    let mut i = init(&dir, &run_with(json!({"id": "numeric"})));
    i.secrets = vec![s("VERCEL_TOKEN", "1")];
    i.now = Some(fixed(7));
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    log.settle(&run_with(json!({"id": "numeric"})));
    log.settle(&run_with(json!({"id": "numeric"})));
    assert_eq!(errors.lock().unwrap().len(), 2);
    assert!(!exists(&join(&log.folder, RUN_FILE)));
    assert_eq!(list_kept(&dir), vec![]);
}

#[test]
fn recovery_sanitizes_hints_with_explicitly_supplied_current_secrets() {
    let root = root();
    let dir = path(&root, "hint-privacy");
    std::fs::create_dir_all(join(&dir, "recovered")).unwrap();
    write(
        &join(&dir, "recovered/wire.jsonl"),
        &start_line("recovered", "repo"),
    );
    let t = token();
    let hint = |_: &str| {
        Some(RecoveryHint {
            note: Some(token()),
            verb: Some(token()),
            session: Some(token()),
            branch: None,
        })
    };
    close_open(&dir, &hint, &privacy(&[s("CANOPY_TOKEN", &t)]), 77);
    let kept = read_kept_run(&dir, "recovered").unwrap();
    assert_eq!(kept.note, "<redacted:CANOPY_TOKEN>");
    assert_eq!(kept.verb, "<redacted:CANOPY_TOKEN>");
    assert_eq!(kept.session.as_deref(), Some("<redacted:CANOPY_TOKEN>"));
}

#[test]
fn rebuild_includes_head_only_wires_and_ignores_a_symlink_index_target() {
    let root = root();
    let dir = path(&root, "head-index");
    std::fs::create_dir_all(join(&dir, "head")).unwrap();
    write(&join(&dir, "head/wire.jsonl"), &start_line("head", "repo"));
    assert_eq!(read_kept_head(&dir, "head").unwrap().repo, "repo");
    assert!(!std::path::Path::new(&join(&dir, INDEX)).exists());
    let target = path(&root, "untouched-index");
    write(&target, "untouched");
    std::os::unix::fs::symlink(&target, join(&dir, INDEX)).unwrap();
    let heads = list_kept(&dir);
    assert_eq!(heads.len(), 1);
    assert_eq!(
        (heads[0].id.as_str(), heads[0].status, heads[0].started),
        ("head", RunStatus::Stopped, 5)
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
}

#[test]
fn a_synchronous_open_sees_names_applied_since_the_last_refresh() {
    let root = root();
    let file = path(&root, "new-applied.json");
    write(&file, "{}");
    let l = logger(
        &path(&root, "new-applied"),
        &file,
        vec![("NEW_KEY", "fresh-secret")],
    );
    l.refresh();
    write(&file, &json!({"sink": {"NEW_KEY": "stamp"}}).to_string());
    let log = l.open(&run(), &[], &[], quiet()).expect("no log");
    log.wire(WireDir::Out, r#"{"value":"fresh-secret"}"#);
    log.settle(&run());
    assert_eq!(wire(&log.folder)[1], json!({"value": "<redacted:NEW_KEY>"}));
}

#[test]
fn the_byte_ceiling_also_cuts_an_oversized_end_without_appending_an_end_after_it() {
    let root = root();
    let dir = path(&root, "end-cut");
    let mut i = init(&dir, &run());
    i.max = Some(250);
    let log = RunLog::new(i).unwrap();
    let error = "error ".repeat(100);
    log.settle(&run_with(json!({"error": error})));
    assert_eq!(wire(&log.folder).last().unwrap()["canopy"], "cut");
    assert_eq!(
        read_kept_run(&dir, &run().id).unwrap().error.as_deref(),
        Some(error.as_str())
    );
}

#[test]
fn a_gzip_write_failure_reports_once_and_does_not_reject_or_change_the_run() {
    let root = root();
    let dir = path(&root, "gzip-failure");
    let (on_error, errors) = collect();
    let mut i = init(&dir, &run());
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    std::fs::create_dir(join(&log.folder, WIRE_GZ)).unwrap();
    let value = run();
    log.settle(&value);
    log.settle(&value);
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(value.status, RunStatus::Done);
    assert_eq!(
        read_kept_run(&dir, &value.id).unwrap().status,
        RunStatus::Done
    );
    assert!(exists(&join(&log.folder, WIRE)));
}

#[test]
fn an_actual_wire_write_failure_disables_later_writes_and_reports_once() {
    let root = root();
    let (on_error, errors) = collect();
    let mut i = init(&path(&root, "wire-failure"), &run());
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    faults::FAULTS.with(|f| f.borrow_mut().write = Some("synthetic ENOSPC".into()));
    log.wire(WireDir::Out, "first");
    log.wire(WireDir::Out, "second");
    faults::reset();
    log.settle(&run());
    assert_eq!(
        *errors.lock().unwrap(),
        vec!["synthetic ENOSPC".to_string()]
    );
    assert!(!exists(&join(&log.folder, RUN_FILE)));
}

#[test]
fn head_only_index_fallback_has_a_stable_retention_time() {
    let root = root();
    let dir = path(&root, "head-retention");
    let folder = join(&dir, "oldhead");
    std::fs::create_dir_all(&folder).unwrap();
    let p = join(&folder, WIRE);
    write(&p, &start_line("oldhead", "repo"));
    let f = File::options().write(true).open(&p).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(1000))
        .unwrap();
    drop(f);
    assert_eq!(
        prune_kept(&dir, 1000.0, &HashSet::new(), 2001),
        Pruned {
            removed: vec!["oldhead".into()],
            kept: 0
        }
    );
}

#[test]
fn recovery_redacts_echoed_routing_values_in_hints_and_rejects_an_absent_sanitizer() {
    // the absent sanitizer is a type error here: `close_open` takes the
    // privacy as a parameter
    let root = root();
    let dir = path(&root, "routing-hint");
    std::fs::create_dir_all(join(&dir, "head")).unwrap();
    write(&join(&dir, "head/wire.jsonl"), &start_line("head", "repo"));
    let hint = |_: &str| {
        Some(RecoveryHint {
            note: Some("head repo".into()),
            ..Default::default()
        })
    };
    close_open(&dir, &hint, &privacy(NONE), 77);
    let kept = read_kept_run(&dir, "head").unwrap();
    assert_eq!((kept.id.as_str(), kept.repo_id.as_str()), ("head", "repo"));
    assert_eq!(kept.note, "<redacted:CANOPY_RUN> <redacted:CANOPY_REPO>");
}

#[test]
fn arbitrary_boolean_and_null_protocol_scalars_redact_in_both_directions() {
    let root = root();
    for value in [json!(true), json!(false), Value::Null] {
        let spelling = scalar_text(&value);
        let dir = path(&root, &format!("scalar-{spelling}"));
        let mut i = init(&dir, &run());
        i.secrets = vec![s("CANOPY_CONTEXT", &spelling)];
        let log = RunLog::new(i).unwrap();
        let line = json!({"value": value}).to_string();
        log.wire(WireDir::Out, &line);
        log.wire(WireDir::In, &line);
        log.settle(&run());
        let lines = wire(&log.folder);
        assert_eq!(lines[1], json!({"value": "<redacted:CANOPY_CONTEXT>"}));
        assert_eq!(lines[2]["canopy"], "in");
        assert_eq!(lines[2]["line"], r#"{"value":"<redacted:CANOPY_CONTEXT>"}"#);
    }
    let log = open(&path(&root, "scalar-plain"), &run());
    log.wire(WireDir::Out, "[true,false,null]");
    log.settle(&run());
    assert_eq!(wire(&log.folder)[1], json!([true, false, null]));
}

#[test]
fn credential_rejected_recovery_folders_cannot_reappear_through_head_only_or_snapshot_listing() {
    let root = root();
    for (id, repo_id, with_snapshot, origin) in [
        ("identity", "repo", false, ""),
        ("snapshot", "identity", true, ""),
        ("branch", "repo", true, "identity"),
    ] {
        let dir = path(&root, &format!("reject-{id}"));
        let folder = join(&dir, id);
        std::fs::create_dir_all(&folder).unwrap();
        write(&join(&folder, WIRE), &start_line(id, repo_id));
        if with_snapshot {
            let mut over = json!({"id": id, "repoId": repo_id});
            if !origin.is_empty() {
                over["branch"] = branch(origin);
            }
            write(
                &join(&folder, RUN_FILE),
                &run_with(over).to_json().to_string(),
            );
        }
        let secrets = [s("CANOPY_TOKEN", "identity")];
        assert_eq!(
            close_open(&dir, &no_hint, &privacy(&secrets), 77),
            Vec::<String>::new()
        );
        assert_eq!(list_kept(&dir), vec![]);
        assert_eq!(rebuild_index(&dir), vec![]);
        assert!(read_kept_run(&dir, id).is_none());
        assert!(
            !std::fs::read_to_string(join(&dir, INDEX))
                .unwrap()
                .contains("identity")
        );
    }
}

#[test]
fn malformed_unreadable_and_vanished_applied_sources_fail_closed_until_repaired() {
    let root = root();
    for broken in ["json", "shape", "directory", "missing"] {
        let dir = path(&root, &format!("bad-applied-{broken}"));
        let file = path(&root, &format!("bad-applied-{broken}.json"));
        let valid = json!({"sink": {"PROVIDER_KEY": "stamp"}}).to_string();
        write(&file, &valid);
        let l = logger(&dir, &file, vec![("PROVIDER_KEY", "provider-secret")]);
        l.refresh();
        match broken {
            "json" => write(&file, "{"),
            "shape" => write(&file, &json!({"sink": {"PROVIDER_KEY": 1}}).to_string()),
            _ => std::fs::remove_file(&file).unwrap(),
        }
        if broken == "directory" {
            std::fs::create_dir(&file).unwrap();
        }
        let (on_error, errors) = collect();
        assert!(l.open(&run(), &[], &[], on_error).is_none());
        assert_eq!(errors.lock().unwrap().len(), 1);
        assert!(l.current_secrets(&[]).unwrap_err().contains("applied"));
        assert_eq!(list_kept(&dir), vec![]);
        if broken == "directory" {
            std::fs::remove_dir_all(&file).unwrap();
        }
        write(&file, &valid);
        l.refresh();
        let log = l
            .open(&run(), &[], &[], quiet())
            .expect("repair must restore logging");
        log.wire(WireDir::Out, r#"{"value":"provider-secret"}"#);
        log.settle(&run());
        assert_eq!(
            wire(&log.folder)[1],
            json!({"value": "<redacted:PROVIDER_KEY>"})
        );
    }
}

#[test]
fn an_initially_absent_applied_source_is_allowed_but_an_initially_malformed_source_is_refused() {
    let root = root();
    let dir = path(&root, "initial-applied");
    let file = path(&root, "initial-applied.json");
    let l = logger(&dir, &file, vec![]);
    let log = l.open(&run(), &[], &[], quiet());
    assert!(log.is_some());
    log.unwrap().settle(&run());
    write(&file, "[]");
    let other = logger(&dir, &file, vec![]);
    let (on_error, errors) = collect();
    assert!(
        other
            .open(&run_with(json!({"id": "bad"})), &[], &[], on_error)
            .is_none()
    );
    assert_eq!(errors.lock().unwrap().len(), 1);
}

#[test]
fn oversized_start_records_cut_before_argv_bytes_and_retain_a_recoverable_private_head() {
    let root = root();
    for settle in [true, false] {
        let dir = path(&root, &format!("big-header-{settle}"));
        let value = run_with(json!({"id": "header"}));
        let mut i = init(&dir, &value);
        i.max = Some(100);
        i.argv = vec!["claude".into(), "large-argument-".repeat(10000)];
        i.now = Some(fixed(5));
        let log = RunLog::new(i).unwrap();
        assert!(std::fs::metadata(join(&log.folder, WIRE)).unwrap().len() <= 100);
        assert!(
            !std::fs::read_to_string(join(&log.folder, WIRE))
                .unwrap()
                .contains("large-argument")
        );
        let head = read_kept_run(&dir, "header").unwrap();
        assert_eq!(
            (head.id.as_str(), head.status, head.repo_id.as_str()),
            ("header", RunStatus::Stopped, "repo")
        );
        if settle {
            log.settle(&run_with(json!({"id": "header", "status": "limited"})));
        } else {
            assert_eq!(close_open(&dir, &no_hint, &privacy(NONE), 77), ["header"]);
        }
        assert_eq!(
            wire(&log.folder),
            vec![json!({"canopy": "cut", "at": 5, "bytes": 0})]
        );
        assert_eq!(
            read_kept_run(&dir, "header").unwrap().status,
            if settle {
                RunStatus::Limited
            } else {
                RunStatus::Stopped
            }
        );
    }
}

#[test]
fn private_boolean_and_null_scalar_values_redact_without_relying_on_context_name_classification() {
    let root = root();
    for value in [json!(true), json!(false), Value::Null] {
        let spelling = scalar_text(&value);
        let dir = path(&root, &format!("private-scalar-{spelling}"));
        let falsy = value == json!(false);
        let mut over = json!({"expectsChange": falsy, "chat": falsy});
        if value.is_null() {
            over["prompt"] = json!({"id": "p", "kind": "proposal", "plan": "", "auto": false});
        }
        let current = run_with(over);
        let mut i = init(&dir, &current);
        i.secrets = vec![s("VERCEL_TOKEN", &spelling)];
        let log = RunLog::new(i).unwrap();
        let line = json!({"value": value}).to_string();
        log.wire(WireDir::Out, &line);
        log.wire(WireDir::In, &line);
        log.settle(&current);
        let lines = wire(&log.folder);
        assert_eq!(lines[1], json!({"value": "<redacted:VERCEL_TOKEN>"}));
        assert_eq!(lines[2]["canopy"], "in");
        assert_eq!(lines[2]["line"], r#"{"value":"<redacted:VERCEL_TOKEN>"}"#);
    }
}

#[test]
fn a_credential_colliding_with_a_typed_null_fact_fails_closed() {
    let root = root();
    let dir = path(&root, "null-fact");
    let (on_error, errors) = collect();
    let mut i = init(&dir, &run());
    i.secrets = vec![s("VERCEL_TOKEN", "null")];
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    log.settle(&run());
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(list_kept(&dir), vec![]);
}

fn identity_wire(dir: &str) -> String {
    let folder = join(dir, "identity");
    std::fs::create_dir_all(&folder).unwrap();
    write(&join(&folder, WIRE), &start_line("identity", "repo"));
    folder
}

#[test]
fn a_rejected_recovery_record_stays_excluded_when_its_folder_cannot_be_removed() {
    let root = root();
    let dir = path(&root, "reject-undeletable");
    let folder = identity_wire(&dir);
    faults::FAULTS.with(|f| f.borrow_mut().rm = Some(folder.clone()));
    let secrets = [s("CANOPY_TOKEN", "identity")];
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(&secrets), 77),
        Vec::<String>::new()
    );
    faults::reset();
    assert!(exists(&folder));
    assert_eq!(list_kept(&dir), vec![]);
    assert_eq!(rebuild_index(&dir), vec![]);
    assert!(read_kept_run(&dir, "identity").is_none());
}

#[test]
fn a_runlog_credential_rejection_attempts_removal_even_when_its_marker_cannot_be_written() {
    let root = root();
    let dir = path(&root, "marker-failed-runlog");
    let (on_error, errors) = collect();
    let mut i = init(&dir, &run_with(json!({"id": "numeric"})));
    i.secrets = vec![s("VERCEL_TOKEN", "1")];
    i.now = Some(fixed(7));
    i.on_error = on_error;
    let log = RunLog::new(i).unwrap();
    faults::FAULTS.with(|f| f.borrow_mut().open = Some(".privacy-rejected.tmp".into()));
    log.settle(&run_with(json!({"id": "numeric"})));
    faults::reset();
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert!(!exists(&log.folder));
    assert_eq!(list_kept(&dir), vec![]);
    assert!(read_kept_run(&dir, "numeric").is_none());
}

#[test]
fn recovery_continues_and_removes_a_rejected_record_when_marker_creation_fails() {
    let root = root();
    let dir = path(&root, "marker-failed-recovery");
    for id in ["identity", "healthy"] {
        std::fs::create_dir_all(join(&dir, id)).unwrap();
        write(
            &join(&dir, &format!("{id}/{WIRE}")),
            &start_line(id, "repo"),
        );
    }
    faults::FAULTS.with(|f| f.borrow_mut().open = Some(".privacy-rejected.tmp".into()));
    let secrets = [s("CANOPY_TOKEN", "identity")];
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(&secrets), 77),
        ["healthy"]
    );
    faults::reset();
    assert!(!exists(&join(&dir, "identity")));
    assert_eq!(ids(&list_kept(&dir)), ["healthy"]);
    assert!(
        !std::fs::read_to_string(join(&dir, INDEX))
            .unwrap()
            .contains("identity")
    );
}

#[test]
fn an_unmarked_undeletable_rejection_stays_quarantined_until_durable_exclusion_succeeds() {
    let root = root();
    let dir = path(&root, "marker-and-remove-failed");
    let folder = identity_wire(&dir);
    faults::FAULTS.with(|f| {
        let mut f = f.borrow_mut();
        f.open = Some(".privacy-rejected.tmp".into());
        f.rm = Some(folder.clone());
    });
    let secrets = [s("CANOPY_TOKEN", "identity")];
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(&secrets), 77),
        Vec::<String>::new()
    );
    assert!(faults::FAULTS.with(|f| f.borrow().rm_tries) > 0);
    assert!(exists(&folder));
    assert!(!exists(&join(&folder, REJECTED)));
    assert_eq!(list_kept(&dir), vec![]);
    assert_eq!(rebuild_index(&dir), vec![]);
    assert!(read_kept_run(&dir, "identity").is_none());
    assert!(
        !std::fs::read_to_string(join(&dir, INDEX))
            .unwrap()
            .contains("identity")
    );
    faults::FAULTS.with(|f| f.borrow_mut().open = None);
    assert_eq!(list_kept(&dir), vec![]);
    assert!(exists(&join(&folder, REJECTED)));
    faults::reset();
    assert_eq!(list_kept(&dir), vec![]);
    assert!(read_kept_run(&dir, "identity").is_none());
}

#[test]
fn partial_removal_that_erases_the_rejection_marker_cannot_revive_a_surviving_record() {
    let root = root();
    let dir = path(&root, "partial-rejection-remove");
    let folder = identity_wire(&dir);
    write(
        &join(&folder, RUN_FILE),
        &run_with(json!({"id": "identity"})).to_json().to_string(),
    );
    faults::FAULTS.with(|f| {
        let mut f = f.borrow_mut();
        f.rm = Some(folder.clone());
        f.partial = true;
    });
    let secrets = [s("CANOPY_TOKEN", "identity")];
    assert_eq!(
        close_open(&dir, &no_hint, &privacy(&secrets), 77),
        Vec::<String>::new()
    );
    for _ in 0..3 {
        assert_eq!(list_kept(&dir), vec![]);
        assert_eq!(rebuild_index(&dir), vec![]);
        assert!(read_kept_run(&dir, "identity").is_none());
        assert!(exists(&join(&folder, WIRE)));
        assert!(exists(&join(&folder, RUN_FILE)));
        assert!(!exists(&join(&folder, REJECTED)));
        assert!(
            !std::fs::read_to_string(join(&dir, INDEX))
                .unwrap()
                .contains("identity")
        );
    }
    assert!(faults::FAULTS.with(|f| f.borrow().rm_tries) > 1);
    faults::reset();
    assert_eq!(list_kept(&dir), vec![]);
    assert!(!exists(&folder));
    assert!(read_kept_run(&dir, "identity").is_none());
}

#[test]
fn merged_group_routing_and_priority_enum_survive_a_real_snapshot_with_ordinary_canopy_collisions()
{
    let root = root();
    let dir = path(&root, "merged-attribution");
    let mut b = branch("origin");
    b["group"] = json!("batch-route");
    let value = run_with(
        json!({"group": "batch-route", "priority": "low", "branch": b, "note": "batch-route low"}),
    );
    let mut i = init(&dir, &value);
    i.secrets = vec![
        s("CANOPY_GROUP", "batch-route"),
        s("CANOPY_PRIORITY", "low"),
    ];
    RunLog::new(i).unwrap().settle(&value);
    let kept = read_kept_run(&dir, &value.id).unwrap();
    assert_eq!(kept.group.as_deref(), Some("batch-route"));
    assert_eq!(kept.priority.as_deref(), Some("low"));
    assert_eq!(kept.branch.unwrap().group.as_deref(), Some("batch-route"));
    assert_eq!(
        kept.note,
        "<redacted:CANOPY_GROUP> <redacted:CANOPY_PRIORITY>"
    );
}

#[test]
fn merged_attribution_never_exempts_private_credential_collisions() {
    let root = root();
    for (field, value) in [("group", "batch-route"), ("priority", "low")] {
        let dir = path(&root, &format!("merged-credential-{field}"));
        let (on_error, errors) = collect();
        let mut over = Map::new();
        over.insert(field.into(), json!(value));
        let r = run_with(Value::Object(over));
        let mut i = init(&dir, &r);
        i.secrets = vec![s("CANOPY_TOKEN", value)];
        i.on_error = on_error;
        RunLog::new(i).unwrap().settle(&r);
        assert_eq!(errors.lock().unwrap().len(), 1);
        assert!(read_kept_run(&dir, &r.id).is_none());
    }
}

#[test]
fn a_side_questions_record_keeps_the_run_it_was_asked_beside_its_title_redacted_like_any_text() {
    let root = root();
    let dir = path(&root, "side-question");
    let value = run_with(
        json!({"id": "5ide0001", "action": "chat", "chat": true, "sideOf": {"run": "ab12cd34", "title": "rotate hunter2 in the vault"}}),
    );
    let mut i = init(&dir, &value);
    i.secrets = vec![s("VAULT_PASSWORD", "hunter2")];
    let log = RunLog::new(i).unwrap();
    log.settle(&value);
    assert_eq!(
        read_kept_run(&dir, &value.id).unwrap().side_of,
        Some(RunSide {
            run: "ab12cd34".into(),
            title: "rotate <redacted:VAULT_PASSWORD> in the vault".into()
        })
    );
    let mut bad = value.to_json();
    bad["sideOf"] = json!({"run": "ab12cd34"});
    write(&join(&log.folder, RUN_FILE), &bad.to_string());
    assert!(read_kept_run(&dir, &value.id).is_none());
}

#[test]
fn kept_snapshots_reject_malformed_merged_group_and_priority_fields() {
    let root = root();
    let dir = path(&root, "merged-invalid");
    let value = run();
    let log = open(&dir, &value);
    log.settle(&value);
    for (k, v) in [("group", json!(42)), ("priority", json!("urgent"))] {
        let mut bad = value.to_json();
        bad[k] = v;
        write(&join(&log.folder, RUN_FILE), &bad.to_string());
        assert!(read_kept_run(&dir, &value.id).is_none());
    }
}

#[test]
fn retained_secrets_add_old_values_to_current_and_applied_sources_without_shadowing_or_mutating() {
    let root = root();
    let dir = path(&root, "retained-source");
    let file = path(&root, "retained-applied.json");
    write(
        &file,
        &json!({"process": {"PROVIDER_KEY": "stamp"}}).to_string(),
    );
    let l = DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(dir.clone()),
        applied_file: Some(file.clone()),
        retained_secrets: vec![
            s("CANOPY_VOICE_KEY", "old-voice-value"),
            s("PROVIDER_KEY", "old-provider-value"),
            s("CANOPY_REPO", "repo"),
        ],
        env: Some(Arc::new(|| {
            vec![
                ("CANOPY_VOICE_KEY".into(), Some("new-voice-value".into())),
                ("PROVIDER_KEY".into(), Some("new-provider-value".into())),
            ]
        })),
        ..Default::default()
    });
    l.refresh();
    let p = l.current_secrets(&[]).unwrap();
    assert!(
        p.secrets
            .contains(&s("CANOPY_VOICE_KEY", "old-voice-value"))
    );
    assert!(
        p.secrets
            .contains(&s("CANOPY_VOICE_KEY", "new-voice-value"))
    );
    assert!(
        p.credentials
            .contains(&s("PROVIDER_KEY", "old-provider-value"))
    );
    assert!(
        p.credentials
            .contains(&s("PROVIDER_KEY", "new-provider-value"))
    );
    assert!(!p.credentials.iter().any(|x| x.name == "CANOPY_REPO"));
    let value = run_with(
        json!({"note": "old-voice-value new-voice-value old-provider-value new-provider-value run-provider-value repo"}),
    );
    let (on_error, errors) = collect();
    let log = l
        .open(
            &value,
            &[],
            &env(&[("PROVIDER_KEY", "run-provider-value")]),
            on_error,
        )
        .expect("retained context must preserve trusted metadata");
    log.wire(WireDir::Out, &json!({"text": value.note}).to_string());
    log.settle(&value);
    assert!(errors.lock().unwrap().is_empty());
    let kept = read_kept_run(&dir, &value.id).unwrap();
    assert_eq!(
        (kept.id.as_str(), kept.repo_id.as_str()),
        (value.id.as_str(), "repo")
    );
    assert_eq!(
        kept.note,
        "<redacted:CANOPY_VOICE_KEY> <redacted:CANOPY_VOICE_KEY> <redacted:PROVIDER_KEY> <redacted:PROVIDER_KEY> <redacted:PROVIDER_KEY> <redacted:CANOPY_REPO>"
    );
    let wire_text = serde_json::to_string(&wire(&log.folder)).unwrap();
    for secret in p.secrets.iter().filter(|x| x.name != "CANOPY_REPO") {
        assert!(!wire_text.contains(&secret.value));
    }
    assert!(!wire_text.contains("run-provider-value"));
    write(&file, "broken");
    assert!(l.current_secrets(&[]).unwrap_err().contains("applied"));
    assert!(
        l.open(
            &run_with(json!({"id": "unavailable-retained"})),
            &[],
            &[],
            quiet()
        )
        .is_none()
    );
    write(
        &file,
        &json!({"process": {"PROVIDER_KEY": "new-stamp"}}).to_string(),
    );
    l.refresh();
    assert!(
        l.current_secrets(&[])
            .unwrap()
            .credentials
            .contains(&s("PROVIDER_KEY", "old-provider-value"))
    );
}

#[test]
fn retained_credential_collisions_still_fail_closed_on_trusted_routing_metadata() {
    let root = root();
    let dir = path(&root, "retained-collision");
    let (on_error, errors) = collect();
    let l = DiskRunLogger::new(DiskRunLoggerOpts {
        dir: Some(dir.clone()),
        applied_file: Some(path(&root, "retained-absent")),
        env: Some(Arc::new(Vec::new)),
        retained_secrets: vec![s("CANOPY_TAILCHAN_ANSWER_TOKEN", "ab12cd34")],
        ..Default::default()
    });
    assert!(l.open(&run(), &[], &[], on_error).is_none());
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(list_kept(&dir), vec![]);
}

#[test]
fn a_kept_run_keeps_its_loadouts_equip_and_a_malformed_one_is_refused() {
    let root = root();
    let dir = path(&root, "equip");
    let equip = json!({"loadout": "docs", "model": "haiku", "effort": "low", "skills": ["repo-skill"], "mcp": ["probe"], "off": 3});
    let value = run_with(json!({"id": "equip123", "equip": equip}));
    let log = open(&dir, &value);
    log.settle(&value);
    let want: RunEquip = serde_json::from_value(equip.clone()).unwrap();
    assert_eq!(read_kept_run(&dir, &value.id).unwrap().equip, Some(want));
    for (k, v) in [
        ("effort", json!("warp")),
        ("skills", json!([7])),
        ("off", json!("3")),
        ("pluginsOff", json!("vercel")),
    ] {
        let mut bad = value.to_json();
        bad["equip"][k] = v;
        write(&join(&log.folder, RUN_FILE), &bad.to_string());
        assert!(read_kept_run(&dir, &value.id).is_none(), "{k}");
    }
}

#[test]
fn a_kept_run_keeps_the_plugins_its_loadout_turned_off() {
    let root = root();
    let dir = path(&root, "equip-plugins");
    let equip = json!({"loadout": "docs", "model": "haiku", "effort": "low", "skills": [], "mcp": [], "off": 40, "pluginsOff": ["vercel", "firebase"]});
    let value = run_with(json!({"id": "equip456", "equip": equip}));
    open(&dir, &value).settle(&value);
    let want: RunEquip = serde_json::from_value(equip).unwrap();
    assert_eq!(read_kept_run(&dir, &value.id).unwrap().equip, Some(want));
}

fn kept_tasks(dir: &str, id: &str) -> Value {
    Value::Array(read_kept_run(dir, id).unwrap().tasks.unwrap())
}

#[test]
fn a_kept_coordinator_keeps_its_cards_times_and_group() {
    let root = root();
    let dir = path(&root, "cards");
    let tasks = json!([{"id": "t1", "title": "t", "repo": "repo", "note": "n", "action": "ask", "state": "running", "times": 3, "group": "g-a1b2c3d4"}]);
    let value = run_with(json!({"id": "coordcards", "action": "coordinate", "tasks": tasks}));
    open(&dir, &value).settle(&value);
    assert_eq!(kept_tasks(&dir, &value.id), tasks);
}

#[test]
fn a_kept_coordinator_keeps_each_cards_loadout_workflow_after_flow_branch_limit_files_and_tree() {
    let root = root();
    let dir = path(&root, "cardfacts");
    let cards = json!([
        {"id": "t1", "title": "t", "repo": "repo", "note": "n", "action": "ask", "state": "done", "outcome": "ready", "equip": {"loadout": "feature", "model": "opus", "effort": "high", "skills": ["tdd"], "mcp": ["probe"]}, "workflow": "build-and-check", "workflowRepo": true, "flow": "f1a2b3c4", "branch": "b9c8d7e6", "limited": 1},
        {"id": "t2", "title": "u", "repo": "repo", "note": "m", "action": "propose", "state": "queued", "equip": {"loadout": "quick"}, "after": ["t1"]},
        {"id": "t3", "title": "v", "repo": "repo", "note": "o", "action": "ask", "state": "done", "outcome": "done in tree feat/x", "run": "c1d2e3f4", "files": ["shot.png", "spec.md"], "tree": "feat/x", "treeRepo": "trees:repo-1a2b3c4d/feat-x"}
    ]);
    let value = run_with(json!({"id": "coordfacts", "action": "coordinate", "tasks": cards}));
    open(&dir, &value).settle(&value);
    assert_eq!(kept_tasks(&dir, &value.id), cards);
}

#[test]
fn a_kept_coordinator_written_before_cards_had_files_or_a_tree_still_reads() {
    let root = root();
    let dir = path(&root, "cardsold");
    let tasks = json!([{"id": "t1", "title": "t", "repo": "repo", "note": "n", "action": "ask", "state": "done", "outcome": "landed", "run": "c1d2e3f4"}]);
    let value = run_with(json!({"id": "coordold", "action": "coordinate", "tasks": tasks}));
    let log = open(&dir, &value);
    log.settle(&value);
    // as an older canopy wrote it: no files, tree or treeRepo on any card
    let raw = std::fs::read_to_string(join(&log.folder, RUN_FILE)).unwrap();
    for key in ["\"files\"", "\"tree\"", "\"treeRepo\""] {
        assert!(!raw.contains(key));
    }
    assert_eq!(kept_tasks(&dir, &value.id), tasks);
}

#[test]
fn a_kept_coordinator_keeps_a_project_cards_action_the_goals_anchor_and_its_sprout() {
    let root = root();
    let dir = path(&root, "cardproject");
    let cards = json!([{"id": "t1", "title": "a change counter", "repo": "~goal", "note": "n", "action": "project", "state": "done", "sprout": "sp_0123456789ab", "outcome": "live as shop"}]);
    let value = run_with(
        json!({"id": "coordproject", "action": "coordinate", "repoId": "~goal", "tasks": cards}),
    );
    let log = open(&dir, &value);
    log.settle(&value);
    assert_eq!(kept_tasks(&dir, &value.id), cards);
    // a sprout that is not text, and an action canopy does not know, are refused
    for (k, v) in [("sprout", json!(7)), ("action", json!("build"))] {
        let mut bad = value.to_json();
        bad["tasks"][0][k] = v;
        write(&join(&log.folder, RUN_FILE), &bad.to_string());
        assert!(read_kept_run(&dir, &value.id).is_none(), "{k}");
    }
}

#[test]
fn run_json_is_the_snapshot_in_the_typescripts_own_key_order() {
    let root = root();
    let dir = path(&root, "order");
    let value = run_with(
        json!({"session": "s1", "name": "fox", "nameBy": "words", "agentSettings": {"harness": "claude", "model": "default", "effort": "default"}}),
    );
    let log = open(&dir, &value);
    log.settle(&value);
    let raw = std::fs::read_to_string(join(&log.folder, RUN_FILE)).unwrap();
    assert_eq!(
        raw,
        "{\"id\":\"ab12cd34\",\"repoId\":\"repo\",\"action\":\"ask\",\"verb\":\"Ask\",\"progress\":\"\",\"expectsChange\":false,\"chat\":false,\"harness\":\"claude\",\"note\":\"note\",\"status\":\"done\",\"startedAt\":1000,\"steps\":[],\"prompt\":null,\"session\":\"s1\",\"name\":\"fox\",\"nameBy\":\"words\",\"endedAt\":5000,\"agentSettings\":{\"harness\":\"claude\",\"model\":\"default\",\"effort\":\"default\"},\"result\":{\"text\":\"done\",\"durationMs\":4000,\"turns\":1,\"costUsd\":0.42}}\n"
    );
    let index = std::fs::read_to_string(join(&dir, INDEX)).unwrap();
    assert_eq!(
        index,
        "[{\"id\":\"ab12cd34\",\"repo\":\"repo\",\"action\":\"ask\",\"verb\":\"Ask\",\"harness\":\"claude\",\"status\":\"done\",\"started\":1000,\"ended\":5000,\"cost\":0.42,\"session\":\"s1\",\"name\":\"fox\"}]\n"
    );
}

/// What the TypeScript's RunLog wrote for the same run and wire line
/// (scratch script, 2026-11-28), every field of the snapshot set.
#[test]
fn a_run_with_every_field_and_a_reordered_wire_line_read_as_the_typescript_wrote_them() {
    let root = root();
    let dir = path(&root, "rich");
    let value = run_with(serde_json::from_str(r#"{
        "id": "rich0001", "status": "limited", "outcome": "changed", "parent": "p1", "depth": 1, "canopyTools": true, "unattended": true,
        "group": "g1", "priority": "low", "proposal": "plan", "proposalState": "sent back", "away": false, "awayWhy": "why", "by": "Mac", "who": "u1", "workspace": "ws", "error": "boom",
        "session": "s1", "name": "fox", "nameBy": "words", "agentSettings": {"harness": "claude", "model": "default", "effort": "default"},
        "steps": [
            {"id": "1", "at": 1001, "kind": "text", "text": "hi", "parent": "0"},
            {"id": "2", "at": 1002, "kind": "tool", "tool": {"name": "Bash", "title": "rm x", "status": "ok", "output": "out", "paths": ["x"], "touchesUnknown": true}},
            {"id": "3", "at": 1003, "kind": "note", "text": "n"}
        ],
        "todos": [{"id": "1", "subject": "s", "status": "in_progress", "active": "doing"}],
        "branch": {"name": "run/x", "target": "main", "base": "abc", "dir": "/w", "state": "ready", "origin": "o1", "work": "w1", "group": "g1", "openPr": true, "held": true},
        "limited": {"at": 4000, "text": "usage limit", "resetsAt": 1793026800000, "window": "fiveHour"},
        "flowStep": {"workflow": "wf", "step": "st", "source": "user"}, "sideOf": {"run": "p1", "title": "t"},
        "equip": {"loadout": "l", "model": "m", "effort": "low", "skills": ["a"], "mcp": ["b"], "off": 2, "pluginsOff": ["c"]},
        "result": {"text": "r", "costUsd": 1.5, "durationMs": 12, "turns": 3, "tokens": {"input": 10, "cachedInput": 2, "output": 5, "reasoning": 0, "total": 15}, "model": "opus", "provider": "anthropic"},
        "prompt": {"id": "p2", "kind": "question", "questions": [{"question": "q?", "header": "h", "multiSelect": false, "options": [{"label": "a", "description": "d"}]}]}
    }"#).unwrap());
    let log = open(&dir, &value);
    log.wire(
        WireDir::Out,
        r#"{"b":1,"a":[1.0,2.5e3,"x"],"2":"two","1":true}"#,
    );
    log.settle(&value);
    let raw = std::fs::read_to_string(join(&log.folder, RUN_FILE)).unwrap();
    assert_eq!(
        raw.trim_end(),
        r#"{"id":"rich0001","repoId":"repo","action":"ask","verb":"Ask","progress":"","expectsChange":false,"chat":false,"harness":"claude","note":"note","status":"limited","startedAt":1000,"steps":[{"id":"1","at":1001,"kind":"text","text":"hi","parent":"0"},{"id":"2","at":1002,"kind":"tool","tool":{"name":"Bash","title":"rm x","status":"ok","output":"out","paths":["x"],"touchesUnknown":true}},{"id":"3","at":1003,"kind":"note","text":"n"}],"prompt":{"id":"p2","kind":"question","questions":[{"question":"q?","header":"h","multiSelect":false,"options":[{"label":"a","description":"d"}]}]},"session":"s1","by":"Mac","who":"u1","workspace":"ws","proposal":"plan","error":"boom","awayWhy":"why","name":"fox","nameBy":"words","endedAt":5000,"away":false,"outcome":"changed","parent":"p1","depth":1,"canopyTools":true,"unattended":true,"group":"g1","priority":"low","proposalState":"sent back","agentSettings":{"harness":"claude","model":"default","effort":"default"},"equip":{"loadout":"l","model":"m","effort":"low","skills":["a"],"mcp":["b"],"off":2,"pluginsOff":["c"]},"flowStep":{"workflow":"wf","step":"st","source":"user"},"sideOf":{"run":"p1","title":"t"},"limited":{"at":4000,"text":"usage limit","resetsAt":1793026800000,"window":"fiveHour"},"branch":{"name":"run/x","target":"main","base":"abc","dir":"/w","origin":"o1","state":"ready","work":"w1","group":"g1","openPr":true,"held":true},"result":{"text":"r","durationMs":12,"turns":3,"costUsd":1.5,"tokens":{"input":10,"cachedInput":2,"output":5,"reasoning":0,"total":15},"model":"opus","provider":"anthropic"},"todos":[{"id":"1","subject":"s","status":"in_progress","active":"doing"}]}"#
    );
    assert!(raw.ends_with("}\n"));
    let f = File::open(join(&log.folder, WIRE_GZ)).unwrap();
    let mut text = String::new();
    flate2::read::GzDecoder::new(f)
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(
        text.split('\n').nth(1),
        Some(r#"{"1":true,"2":"two","b":1,"a":[1,2500,"x"]}"#)
    );
}
