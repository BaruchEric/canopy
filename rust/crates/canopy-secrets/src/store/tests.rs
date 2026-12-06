use super::*;
use canopy_core::secretfile::{get, parse_secret_file, verify_file, with_key};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

const BREAKGLASS: &str = "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";

struct Fixture {
    dir: TempDir,
    remote: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let remote = dir.path().join("remote.git");
        let status = Command::new("git")
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(&remote)
            .status()
            .expect("git init");
        assert!(status.success());
        Self { dir, remote }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn moved_remote(&self) -> PathBuf {
        self.dir.path().join("moved.git")
    }
}

fn logs() -> Arc<Mutex<Vec<String>>> {
    Arc::new(Mutex::new(Vec::new()))
}

fn options(
    data: PathBuf,
    remote: Option<PathBuf>,
    lines: &Arc<Mutex<Vec<String>>>,
) -> StoreOptions {
    let lines = Arc::clone(lines);
    StoreOptions {
        data,
        remote: remote.map(|path| path.display().to_string()),
        breakglass: BREAKGLASS.to_string(),
        log: Arc::new(move |line| {
            lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.to_string());
        }),
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn add_mac(file: &SecretFile) -> SecretFile {
    let mut next = file.clone();
    next.keys = with_key(&next.keys, "mac", BREAKGLASS);
    next
}

#[tokio::test]
async fn git_preserves_the_key_and_known_hosts_paths_as_single_arguments() {
    let f = Fixture::new();
    let data = f.dir.path().join("A person's files");
    let store = Store::open(options(data.clone(), None, &logs()))
        .await
        .unwrap();
    let ssh = store.ssh_command();
    let script = format!("printf '%s\\n' {}", ssh.strip_prefix("ssh ").unwrap());
    let output = Command::new("sh").args(["-c", &script]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let args: Vec<_> = stdout.lines().collect();
    assert_eq!(args[1], data.join("keys/deploy").to_str().unwrap());
    assert_eq!(
        args[5],
        format!("UserKnownHostsFile=\"{}/keys/known_hosts\"", data.display())
    );
}

#[tokio::test]
async fn first_start_makes_private_keys_signed_file_and_pushes() {
    let f = Fixture::new();
    let quiet = logs();
    let store = Store::open(options(f.data(), Some(f.remote.clone()), &quiet))
        .await
        .unwrap();
    let paths = store_paths(f.data());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&paths.identity)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400
        );
        assert_eq!(
            std::fs::metadata(&paths.signing_key)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400
        );
        assert_eq!(
            std::fs::metadata(&paths.file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
    assert_eq!(get(&store.file.keys, "mini"), Some(&store.recipient));
    assert_eq!(
        get(&store.file.keys, "breakglass"),
        Some(&BREAKGLASS.to_string())
    );
    assert_eq!(store.unpushed, 0);
    let pushed = parse_secret_file(&git(&f.remote, &["show", "main:secrets.json"])).unwrap();
    assert!(verify_file(&pushed, &store.public_b64));
}

#[tokio::test]
async fn second_start_keeps_keys_and_head() {
    let f = Fixture::new();
    let first_logs = logs();
    let first = Store::open(options(f.data(), Some(f.remote.clone()), &first_logs))
        .await
        .unwrap();
    let second_logs = logs();
    let second = Store::open(options(f.data(), Some(f.remote), &second_logs))
        .await
        .unwrap();
    let lines = second_logs.lock().unwrap();
    assert!(
        lines
            .iter()
            .filter(|line| !line.contains("recipient"))
            .count()
            == 0
    );
    assert_eq!(second.recipient, first.recipient);
    assert_eq!(second.public_b64, first.public_b64);
    assert_eq!(second.head, first.head);
}

#[tokio::test]
async fn commit_signs_with_canopy_identity_and_pushes() {
    let f = Fixture::new();
    let quiet = logs();
    let mut store = Store::open(options(f.data(), Some(f.remote.clone()), &quiet))
        .await
        .unwrap();
    let next = add_mac(&store.file);
    store
        .commit(next, "secrets: add the mac key")
        .await
        .unwrap();
    assert_eq!(
        git(&f.remote, &["log", "-1", "--format=%ae %s", "main"]),
        "canopy@mini secrets: add the mac key"
    );
    let pushed = parse_secret_file(&git(&f.remote, &["show", "main:secrets.json"])).unwrap();
    assert_eq!(get(&pushed.keys, "mac"), Some(&BREAKGLASS.to_string()));
    assert!(verify_file(&pushed, &store.public_b64));
}

#[tokio::test]
async fn failed_push_keeps_commit_and_counts_it() {
    let f = Fixture::new();
    let quiet = logs();
    let mut store = Store::open(options(f.data(), Some(f.remote.clone()), &quiet))
        .await
        .unwrap();
    tokio::fs::remove_dir_all(&f.remote).await.unwrap();
    let next = add_mac(&store.file);
    store
        .commit(next, "secrets: add the mac key")
        .await
        .unwrap();
    assert_eq!(store.unpushed, 1);
    assert_eq!(
        git(&store_paths(f.data()).repo, &["log", "-1", "--format=%s"]),
        "secrets: add the mac key"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn failed_commit_restores_signed_file_and_can_retry() {
    let f = Fixture::new();
    let quiet = logs();
    let mut store = Store::open(options(f.data(), None, &quiet)).await.unwrap();
    let paths = store_paths(f.data());
    let before = tokio::fs::read(&paths.file).await.unwrap();
    let hook = paths.repo.join(".git/hooks/pre-commit");
    tokio::fs::write(&hook, "#!/bin/sh\nexit 1\n")
        .await
        .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let next = add_mac(&store.file);
    let error = match store.commit(next, "secrets: rejected").await {
        Ok(()) => panic!("the pre-commit hook was ignored"),
        Err(error) => error,
    };
    assert!(error.contains("the commit failed"), "{error}");
    assert_eq!(store.file.seq, 1);
    assert_eq!(tokio::fs::read(&paths.file).await.unwrap(), before);
    assert_eq!(git(&paths.repo, &["status", "--porcelain"]), "");

    tokio::fs::remove_file(&hook).await.unwrap();
    let next = add_mac(&store.file);
    store.commit(next, "secrets: retry").await.unwrap();
    assert_eq!(store.file.seq, 2);
    assert_eq!(get(&store.file.keys, "mac"), Some(&BREAKGLASS.to_string()));
}

#[tokio::test]
async fn refuses_a_file_not_signed_by_this_mini() {
    let f = Fixture::new();
    let quiet = logs();
    Store::open(options(f.data(), Some(f.remote.clone()), &quiet))
        .await
        .unwrap();
    let path = store_paths(f.data()).file;
    let text = tokio::fs::read_to_string(&path).await.unwrap();
    tokio::fs::write(
        &path,
        text.replace(BREAKGLASS, &BREAKGLASS.replace("xtc4", "xtc5")),
    )
    .await
    .unwrap();
    let error = match Store::open(options(f.data(), Some(f.remote), &quiet)).await {
        Ok(_) => panic!("the tampered file opened"),
        Err(error) => error,
    };
    assert!(error.contains("not signed by this mini's key"), "{error}");
}

#[tokio::test]
async fn older_or_unsigned_remote_files_are_not_merged() {
    let f = Fixture::new();
    let lines = logs();
    let mut store = Store::open(options(f.data(), Some(f.remote.clone()), &lines))
        .await
        .unwrap();
    let next = add_mac(&store.file);
    store
        .commit(next, "secrets: add the mac key")
        .await
        .unwrap();
    let seq = store.file.seq;

    let work = f.dir.path().join("work");
    let status = Command::new("git")
        .args(["clone", "-q"])
        .arg(&f.remote)
        .arg(&work)
        .status()
        .unwrap();
    assert!(status.success());
    let old = git(&work, &["show", "HEAD~1:secrets.json"]);
    tokio::fs::write(work.join("secrets.json"), format!("{old}\n"))
        .await
        .unwrap();
    let status = Command::new("git")
        .args(["-C"])
        .arg(&work)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qam",
            "put back",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        Command::new("git")
            .args(["-C"])
            .arg(&work)
            .args(["push", "-q", "origin", "HEAD:main"])
            .status()
            .unwrap()
            .success()
    );

    let second = Store::open(options(f.data(), Some(f.remote.clone()), &lines))
        .await
        .unwrap();
    assert_eq!(second.file.seq, seq);
    assert_eq!(get(&second.file.keys, "mac"), Some(&BREAKGLASS.to_string()));
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("older"))
    );

    let unsigned = tokio::fs::read_to_string(work.join("secrets.json"))
        .await
        .unwrap()
        .replace("\"seq\": 1", "\"seq\": 99");
    tokio::fs::write(work.join("secrets.json"), unsigned)
        .await
        .unwrap();
    assert!(
        Command::new("git")
            .args(["-C"])
            .arg(&work)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qam",
                "unsigned"
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args(["-C"])
            .arg(&work)
            .args(["push", "-q", "origin", "HEAD:main"])
            .status()
            .unwrap()
            .success()
    );

    let third = Store::open(options(f.data(), Some(f.remote), &lines))
        .await
        .unwrap();
    assert_eq!(third.file.seq, seq);
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("not signed"))
    );
}

#[tokio::test]
async fn each_commit_raises_signed_sequence() {
    let f = Fixture::new();
    let quiet = logs();
    let mut store = Store::open(options(f.data(), Some(f.remote), &quiet))
        .await
        .unwrap();
    let first = store.file.seq;
    let next = add_mac(&store.file);
    store
        .commit(next, "secrets: add the mac key")
        .await
        .unwrap();
    assert_eq!(store.file.seq, first + 1);
}

#[tokio::test]
async fn adding_remote_pushes_waiting_local_commits_and_moved_remote_waits() {
    let f = Fixture::new();
    let quiet = logs();
    let mut local = Store::open(options(f.data(), None, &quiet)).await.unwrap();
    let next = add_mac(&local.file);
    local
        .commit(next, "secrets: add the mac key")
        .await
        .unwrap();

    let lines = logs();
    let pushed = Store::open(options(f.data(), Some(f.remote.clone()), &lines))
        .await
        .unwrap();
    assert_eq!(pushed.unpushed, 0);
    assert!(
        !lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("split"))
    );
    assert_eq!(
        git(&f.remote, &["log", "-1", "--format=%s", "main"]),
        "secrets: add the mac key"
    );

    let moved = f.moved_remote();
    let later = Store::open(options(f.data(), Some(moved.clone()), &quiet))
        .await
        .unwrap();
    assert_eq!(
        git(
            &store_paths(f.data()).repo,
            &["remote", "get-url", "origin"]
        ),
        moved.display().to_string()
    );
    assert!(later.unpushed > 0);
}

#[tokio::test]
async fn works_without_a_remote() {
    let f = Fixture::new();
    let quiet = logs();
    let store = Store::open(options(f.data(), None, &quiet)).await.unwrap();
    assert_eq!(store.unpushed, 0);
    assert!(
        store
            .head
            .as_deref()
            .is_some_and(|head| head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit()))
    );
}
