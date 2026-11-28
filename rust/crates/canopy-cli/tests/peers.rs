//! peersync.test.ts's cases that run the CLI: "canopy peers gate" and
//! "canopy peers CLI honours peerSync", against the built canopy-rs. Every
//! run gets a cleared environment with a scratch HOME and config dir of
//! its own, so no test reads a real config or reaches a backend. The ssh
//! a clone runs is a script that runs the gate as sshd's forced command
//! would, here.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_canopy-rs");
const SEED_SERVED_AS: &str =
    "a seed is served only as _incubator/<name>, from canopy's mirror of it";

/// A scratch folder of this test's own, removed when it goes.
struct Scratch {
    path: String,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn scratch() -> Scratch {
    static N: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "cpy-peers-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).unwrap();
    Scratch {
        path: path.to_string_lossy().into_owned(),
    }
}

fn join(a: &str, b: &str) -> String {
    format!("{}/{b}", a.trim_end_matches('/'))
}

fn write(path: &str, body: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn mkdir(path: &str) {
    std::fs::create_dir_all(path).unwrap();
}

fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// git with these words in `cwd`, the test's own environment
fn git_at(cwd: &str, words: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new("git")
        .current_dir(cwd)
        .args(words)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("git runs")
}

fn sh(cwd: &str, words: &[&str]) -> String {
    let out = git_at(cwd, words, &[]);
    assert!(out.status.success(), "git {words:?}: {}", text(&out.stderr));
    text(&out.stdout).trim().to_string()
}

fn init(dir: &str) {
    mkdir(dir);
    sh(dir, &["init", "-q", "-b", "main"]);
    sh(dir, &["config", "user.email", "t@t"]);
    sh(dir, &["config", "user.name", "t"]);
}

fn commit(dir: &str, name: &str, body: &str) -> String {
    write(&join(dir, name), body);
    sh(dir, &["add", "-A"]);
    sh(dir, &["commit", "-q", "-m", &format!("c {name}")]);
    sh(dir, &["rev-parse", "HEAD"])
}

/// The "ws" workspace: group/a with a commit, an ignored .env and a GitHub
/// origin.
fn ws_of(root: &str) -> String {
    let ws = join(root, "ws");
    let a = join(&ws, "group/a");
    init(&a);
    commit(&a, "r.txt", "r\n");
    sh(&a, &["remote", "add", "origin", "git@github.com:x/a.git"]);
    write(&join(&a, ".gitignore"), ".env\nsecret.key\n");
    write(&join(&a, ".env"), "A=1\n");
    ws
}

/// canopy-rs with these words and only this environment (PATH kept).
fn canopy(words: &[&str], cwd: &str, env: &[(&str, &str)]) -> Output {
    Command::new(BIN)
        .current_dir(cwd)
        .args(words)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("canopy-rs runs")
}

/// `canopy peers gate --root <ws>` for one forced command, as a peer's key
/// would run it, with HOME at `root` and a config dir of its own.
fn gate(command: &str, ws: &str, root: &str, config: &str, more: &[(&str, &str)]) -> Output {
    let mut env = vec![
        ("SSH_ORIGINAL_COMMAND", command),
        ("HOME", root),
        ("CANOPY_CONFIG_DIR", config),
    ];
    env.extend(more);
    canopy(&["peers", "gate", "--root", ws], root, &env)
}

/// A stand-in for ssh: drops the host and runs the gate on what is left,
/// as sshd's forced command does, with `extra` set in front.
fn fake_ssh(root: &str, ws: &str, config: &str, extra: &str) -> String {
    let fake = join(root, "fake-ssh");
    write(
        &fake,
        &format!(
            "#!/bin/sh\nshift\nSSH_ORIGINAL_COMMAND=\"$*\" HOME={root} CANOPY_CONFIG_DIR={config} {extra} exec {BIN} peers gate --root {ws}\n"
        ),
    );
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    fake
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

// describe("canopy peers gate")

#[test]
fn answers_list_and_refuses_a_shell() {
    let t = scratch();
    let ws = ws_of(&t.path);
    let cfg = join(&t.path, "cfg");
    let ok = gate("'canopy-peer' 'list'", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&ok), 0, "{}", text(&ok.stderr));
    let list: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "group/a")
    );
    let no = gate("sh -c id", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&no), 1);
    assert!(text(&no.stderr).contains("canopy-peer: refused"));
}

#[test]
fn serves_a_seed_from_canopys_mirror_and_runs_nothing_in_the_seed_no_mirror_no_serve() {
    let t = scratch();
    let root = &t.path;
    let ws = ws_of(root);
    let cfg = join(root, "cfg");
    let seed = join(&ws, "_incubator/gated");
    init(&seed);
    let head = commit(&seed, "s.txt", "s\n");
    let no = gate(&format!("git-upload-pack '{seed}'"), &ws, root, &cfg, &[]);
    assert_eq!(code(&no), 1);
    assert!(
        text(&no.stderr).contains("canopy has no mirror of this seed yet"),
        "{}",
        text(&no.stderr)
    );
    // canopy's mirror, as SeedMirrors makes it: a bare repo with every ref
    // and HEAD detached at the seed's
    let mirror = join(&ws, ".canopy-mirrors/gated/.git");
    mkdir(&mirror);
    sh(&mirror, &["init", "-q", "--bare"]);
    sh(
        &mirror,
        &[
            "fetch",
            "-q",
            "--prune",
            "--no-tags",
            "--update-head-ok",
            "--",
            &seed,
            "+refs/*:refs/*",
        ],
    );
    sh(&mirror, &["update-ref", "--no-deref", "HEAD", &head]);
    // from here any git run in the seed fails on its config
    write(&join(&seed, ".git/config"), "[broken\n");
    let fake = fake_ssh(root, &ws, &cfg, "");
    let env = [
        ("GIT_SSH_COMMAND", fake.as_str()),
        ("GIT_SSH_VARIANT", "simple"),
    ];
    for (asked, dest) in [
        ("ws/_incubator/gated", "seed-clone"),
        ("ws/_incubator/gated/.git", "seed-clone-git"),
    ] {
        let into = join(root, dest);
        let r = git_at(
            root,
            &[
                "-c",
                "init.defaultBranch=main",
                "clone",
                "-q",
                "--no-checkout",
                &format!("peerhost:{asked}"),
                &into,
            ],
            &env,
        );
        assert_eq!(text(&r.stderr), "");
        assert!(r.status.success());
        assert_eq!(sh(&into, &["rev-parse", "origin/main"]), head);
    }
    let refused = |path: &str| {
        let r = gate(&format!("git-upload-pack '{path}'"), &ws, root, &cfg, &[]);
        assert_eq!(code(&r), 1, "{path}");
        assert!(
            text(&r.stderr).contains(SEED_SERVED_AS),
            "{path}: {}",
            text(&r.stderr)
        );
    };
    refused(&join(&ws, "_incubator"));
    // the mirror by its own path, and by a link to it, is refused
    refused(&join(&ws, ".canopy-mirrors/gated/.git"));
    std::os::unix::fs::symlink(join(&ws, ".canopy-mirrors/gated"), join(&ws, "to-mirror")).unwrap();
    refused(&join(&ws, "to-mirror"));
    refused(&join(&seed, "sub"));
}

#[test]
fn refuses_every_other_way_into_a_seed_upload_pack_would_open() {
    let t = scratch();
    let root = &t.path;
    let ws = ws_of(root);
    let cfg = join(root, "cfg");
    let seed = join(&ws, "_incubator/hidden");
    mkdir(&seed);
    sh(&seed, &["init", "-q", "-b", "main"]);
    let refused = |path: &str| {
        let r = gate(&format!("git-upload-pack '{path}'"), &ws, root, &cfg, &[]);
        assert_eq!(code(&r), 1, "{path}");
        assert!(
            text(&r.stderr).contains(SEED_SERVED_AS),
            "{path}: {}",
            text(&r.stderr)
        );
    };
    // a link outside the seeds folder that leads into a seed
    std::os::unix::fs::symlink(&seed, join(&ws, "via-link")).unwrap();
    refused(&join(&ws, "via-link"));
    // a name that is not there, whose .git suffix is a link into a seed
    std::os::unix::fs::symlink(&seed, join(&ws, "sneaky.git")).unwrap();
    refused(&join(&ws, "sneaky"));
    // a repo whose .git is a gitfile pointing into a seed
    write(
        &join(&ws, "gitfile/.git"),
        &format!("gitdir: {}\n", join(&seed, ".git")),
    );
    refused(&join(&ws, "gitfile"));
    // a seed name no mirror takes
    refused(&join(&ws, "_incubator/.dot"));
}

#[test]
fn serves_git_upload_pack_so_a_clone_works_through_it() {
    let t = scratch();
    let root = &t.path;
    let ws = ws_of(root);
    let fake = fake_ssh(root, &ws, &join(root, "cfg"), "");
    let env = [
        ("GIT_SSH_COMMAND", fake.as_str()),
        ("GIT_SSH_VARIANT", "simple"),
    ];
    let dest = join(root, "via-gate");
    let r = git_at(root, &["clone", "-q", "peerhost:ws/group/a", &dest], &env);
    assert!(r.status.success(), "{}", text(&r.stderr));
    let push = git_at(&dest, &["push", "origin", "HEAD:refs/heads/evil"], &env);
    assert!(!push.status.success());
}

#[test]
fn a_seed_query_answers_one_unwrapped_base64_line_that_decodes_to_the_files_bytes() {
    let t = scratch();
    let ws = ws_of(&t.path);
    let r = gate(
        "'canopy-peer' 'seed' 'group/a' '.env'",
        &ws,
        &t.path,
        &join(&t.path, "cfg"),
        &[],
    );
    assert_eq!(code(&r), 0, "{}", text(&r.stderr));
    let out = text(&r.stdout);
    let line = out.strip_suffix('\n').unwrap_or(&out);
    assert!(!line.contains('\n'));
    assert_eq!(line, "QT0xCg==");
}

#[test]
fn a_path_outside_the_root_is_refused_exit_1_canopy_peer_on_stderr_nothing_on_stdout() {
    let t = scratch();
    let ws = ws_of(&t.path);
    let r = gate(
        "git-upload-pack '/etc'",
        &ws,
        &t.path,
        &join(&t.path, "cfg"),
        &[],
    );
    assert_eq!(code(&r), 1);
    assert_eq!(text(&r.stdout), "");
    assert!(text(&r.stderr).contains("canopy-peer:"));
}

#[test]
fn git_upload_pack_runs_with_an_explicit_minimal_env_git_config_parameters_cannot_run_a_hook() {
    let t = scratch();
    let root = &t.path;
    let ws = ws_of(root);
    let marker = join(root, "hook-marker");
    let fake = fake_ssh(
        root,
        &ws,
        &join(root, "cfg"),
        &format!("GIT_CONFIG_PARAMETERS=\"'uploadpack.packObjectsHook=touch {marker}'\""),
    );
    let env = [
        ("GIT_SSH_COMMAND", fake.as_str()),
        ("GIT_SSH_VARIANT", "simple"),
    ];
    let r = git_at(
        root,
        &[
            "clone",
            "-q",
            "peerhost:ws/group/a",
            &join(root, "via-gate-hook"),
        ],
        &env,
    );
    assert!(r.status.success(), "{}", text(&r.stderr)); // the clone itself still works
    assert!(!exists(&marker)); // but the injected hook never ran
}

#[test]
fn answers_list_even_when_peer_sync_is_off_the_gate_is_not_this_machines_sync_mode() {
    let t = scratch();
    let ws = ws_of(&t.path);
    let cfg = join(&t.path, "cfg-off");
    write(&join(&cfg, "config.json"), r#"{"peerSync":"off"}"#);
    let r = gate("'canopy-peer' 'list'", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&r), 0, "{}", text(&r.stderr));
    assert!(text(&r.stdout).contains("\"id\":\"group/a\""));
}

#[test]
fn a_config_file_that_is_present_but_unreadable_refuses_every_query_quietly_and_is_left_untouched()
{
    let t = scratch();
    let ws = ws_of(&t.path);
    let cfg = join(&t.path, "cfg-bad");
    let path = join(&cfg, "config.json");
    write(&path, "{ not json");
    let r = gate("'canopy-peer' 'list'", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&r), 1);
    assert_eq!(text(&r.stdout), "");
    assert!(text(&r.stderr).contains("canopy-peer: config unreadable"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json"); // never rewritten
    let names: Vec<String> = std::fs::read_dir(&cfg)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["config.json"]); // no .corrupt-* quarantine file
}

#[test]
fn a_refused_command_never_reads_the_config_at_all_still_refused_with_a_broken_one_and_it_stays_untouched()
 {
    let t = scratch();
    let ws = ws_of(&t.path);
    let cfg = join(&t.path, "cfg-bad2");
    let path = join(&cfg, "config.json");
    write(&path, "{ not json");
    let r = gate("sh -c id", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&r), 1);
    let err = text(&r.stderr);
    assert!(err.contains("canopy-peer: refused"));
    assert!(!err.contains("config unreadable"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn a_canopy_peer_seeds_query_runs_its_in_process_git_calls_with_no_git_vars_git_config_parameters_cannot_set_a_hook()
 {
    let t = scratch();
    let ws = ws_of(&t.path);
    let marker = join(&t.path, "fsmonitor-marker");
    let param = format!("'core.fsmonitor=touch {marker}'");
    let r = gate(
        "'canopy-peer' 'seeds' 'group/a'",
        &ws,
        &t.path,
        &join(&t.path, "cfg"),
        &[("GIT_CONFIG_PARAMETERS", &param)],
    );
    assert_eq!(code(&r), 0, "{}", text(&r.stderr));
    assert_eq!(text(&r.stdout), "[\".env\"]\n");
    assert!(!exists(&marker));
}

#[test]
fn a_config_that_parses_but_is_not_a_plain_object_an_array_is_refused_like_an_unreadable_one() {
    let t = scratch();
    let ws = ws_of(&t.path);
    let cfg = join(&t.path, "cfg-array");
    write(&join(&cfg, "config.json"), "[1]");
    let r = gate("'canopy-peer' 'list'", &ws, &t.path, &cfg, &[]);
    assert_eq!(code(&r), 1);
    assert_eq!(text(&r.stdout), "");
    assert!(text(&r.stderr).contains("canopy-peer: config unreadable"));
}

// describe("canopy peers CLI honours peerSync")

fn peers_config(dir: &str, sync: &str) {
    write(
        &join(dir, "config.json"),
        &format!(
            r#"{{"self":"mac","peers":[{{"name":"mini","alias":"mini","root":"/tmp/nowhere","role":"git"}}],"peerSync":"{sync}"}}"#
        ),
    );
}

#[test]
fn off_refuses_every_subcommand_but_status_and_gate() {
    let t = scratch();
    let cfg = join(&t.path, "cfg");
    peers_config(&cfg, "off");
    let env = [
        ("CANOPY_CONFIG_DIR", cfg.as_str()),
        ("HOME", t.path.as_str()),
    ];
    let sync = canopy(&["peers", "sync"], &t.path, &env);
    assert_eq!(code(&sync), 1);
    assert!(text(&sync.stderr).contains("canopy: peer sync is off"));
    let status = canopy(&["peers", "status"], &t.path, &env);
    assert_eq!(code(&status), 0, "{}", text(&status.stderr));
    assert!(text(&status.stdout).contains("self: mac"));
}

#[test]
fn take_with_a_detached_head_and_no_branch_argument_refuses_instead_of_guessing_main() {
    let t = scratch();
    let mac = join(&t.path, "clidetached-mac");
    init(&mac);
    commit(&mac, "a.txt", "one\n");
    sh(&mac, &["checkout", "-q", "--detach"]);
    // Stands in for a WIP that arrived from an earlier fetch: take reads
    // only this ref and the peer name.
    let wip = sh(&mac, &["rev-parse", "HEAD"]);
    sh(&mac, &["update-ref", "refs/peer-wip/mini/main", &wip]);
    let cfg = join(&t.path, "cfg");
    peers_config(&cfg, "on");
    let env = [
        ("CANOPY_CONFIG_DIR", cfg.as_str()),
        ("HOME", t.path.as_str()),
    ];
    let r = canopy(
        &[
            "peers",
            "take",
            "clidetached-mac",
            "mini",
            "--root",
            &t.path,
        ],
        &t.path,
        &env,
    );
    assert_eq!(code(&r), 1);
    assert!(text(&r.stderr).contains("HEAD is detached; name a branch"));
}

#[test]
fn with_no_root_and_no_backend_to_ask_sync_refuses_instead_of_using_the_current_directory() {
    let t = scratch();
    let cwd = join(&t.path, "clinoroot");
    init(&cwd);
    commit(&cwd, "a.txt", "one\n");
    let cfg = join(&t.path, "cfg");
    peers_config(&cfg, "on");
    // port 9 (discard) has no canopy on it, so the CLI never reaches a live
    // server
    let env = [
        ("CANOPY_CONFIG_DIR", cfg.as_str()),
        ("HOME", t.path.as_str()),
        ("CANOPY_API", "http://127.0.0.1:9"),
    ];
    let r = canopy(&["peers", "sync"], &cwd, &env);
    assert_eq!(code(&r), 1);
    assert!(text(&r.stderr).contains("pass --root"));
    assert_eq!(sh(&cwd, &["status", "--porcelain"]), "");
}
