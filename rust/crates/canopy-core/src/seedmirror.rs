//! canopy's bare mirror of a seed, which the peer gate serves in place of
//! the seed itself (`src/core/seedmirror.ts`, spec amendment 4, ruling 7).
//! What the gate needs is here: where a mirror lives, which seed names can
//! name one, and why a mirror must not be served. The bundles and the
//! mirror sync (`SeedMirrors`) wait on the incubator.

use crate::exec::{ExecOptions, exec, first_line, git_to_file};
use crate::pathx::{basename, dirname, join};
use crate::peers::NO_SUCH_SEED;
use crate::scan::SEEDS_DIR;
use crate::seedgit::{SEED_QUIET_MAX, seed_held, when_seeds_quiet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};
use rand::Rng as _;
use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt as _;

/// where canopy keeps its seed mirrors, under the launch root. A dot
/// folder, so the scan, the watcher's repo list and the gate's list pass
/// over it.
pub const MIRRORS_DIR: &str = ".canopy-mirrors";

/// `mirrorSlug()`: a seed's folder name, when it can name a mirror: one
/// plain segment, `/^[a-z0-9][a-z0-9._-]*$/i`, not ending in `.git`.
pub fn mirror_slug(name: &str) -> Option<&str> {
    let b = name.as_bytes();
    let ok = b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
        && !name.ends_with(".git");
    ok.then_some(name)
}

/// `mirrorPath()`: canopy's bare mirror of the seed `slug`. Named `.git`
/// so a sync that leaves repos alone (the Mac's sync to the mini) leaves
/// it alone too.
pub fn mirror_path(root: &str, slug: &str) -> String {
    join(&join(&join(root, MIRRORS_DIR), slug), ".git")
}

fn is_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `bundleHead()`: the commit named `HEAD` in `git bundle list-heads`.
pub fn bundle_head(listing: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let mut fields = line.trim().split(' ');
        let sha = fields.next()?;
        let reference = fields.next()?;
        (reference == "HEAD" && is_sha(sha)).then(|| sha.to_string())
    })
}

/// The successful result of making a seed bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub head: String,
}

enum BundleAttempt {
    Ready(Bundle),
    Held(String),
}

async fn bundle_now(seed_path: &str, file: &str, timeout_ms: u64) -> Result<BundleAttempt, String> {
    let args = ["bundle", "create", "-", "--all", "HEAD"]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let made = git_to_file(seed_path, &args, file, timeout_ms).await;
    if seed_held(Some(&made.stderr)) {
        return Ok(BundleAttempt::Held(made.stderr.trim().to_string()));
    }
    if made.code != 0 {
        let stderr = made.stderr.to_ascii_lowercase();
        if stderr.contains("ambiguous argument 'head'")
            || stderr.contains("unknown revision")
            || stderr.contains("empty bundle")
        {
            return Err("the seed has no commit yet".into());
        }
        return Err(format!(
            "git bundle of the seed: {}",
            first_line(&made.stderr)
        ));
    }

    let heads = exec(
        &[
            "git".to_string(),
            "bundle".to_string(),
            "list-heads".to_string(),
            file.to_string(),
        ],
        &ExecOptions {
            timeout_ms: Some(60_000),
            ..Default::default()
        },
    )
    .await;
    let head = if heads.code == 0 {
        bundle_head(&heads.stdout)
    } else {
        None
    };
    let Some(head) = head else {
        let suffix = if heads.code != 0 {
            format!(": {}", first_line(&heads.stderr))
        } else {
            String::new()
        };
        return Err(format!("the seed's bundle names no HEAD{suffix}"));
    };
    Ok(BundleAttempt::Ready(Bundle { head }))
}

const QUIET_POLL: Duration = Duration::from_millis(250);

async fn in_quiet_seed<T, F, Fut>(seed_path: &str, max: Duration, mut f: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    let deadline = Instant::now() + max;
    loop {
        when_seeds_quiet(
            seed_path,
            deadline.saturating_duration_since(Instant::now()),
            QUIET_POLL,
        )
        .await?;
        match f().await {
            Ok(result) => return Ok(result),
            Err(error) if seed_held(Some(&error)) && Instant::now() < deadline => {
                tokio::time::sleep(QUIET_POLL).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Write a bundle of a seed, once its stages are quiet, and return its HEAD.
pub async fn bundle_seed(seed_path: &str, file: &str, timeout_ms: u64) -> Result<Bundle, String> {
    in_quiet_seed(seed_path, SEED_QUIET_MAX, || async {
        match bundle_now(seed_path, file, timeout_ms).await? {
            BundleAttempt::Ready(bundle) => Ok(bundle),
            BundleAttempt::Held(reason) => Err(reason),
        }
    })
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorSync {
    Synced,
    Same,
    Held,
    Empty,
}

type SyncResult = Result<MirrorSync, String>;
pub type MirrorSyncFuture = Shared<BoxFuture<'static, Result<MirrorSync, String>>>;
type SyncFuture = MirrorSyncFuture;

struct MirrorState {
    root: String,
    timeout_ms: u64,
    took: Mutex<HashMap<String, String>>,
    chains: Mutex<HashMap<String, (u64, SyncFuture)>>,
    next_chain: AtomicU64,
}

#[derive(Clone)]
pub struct SeedMirrors {
    state: Arc<MirrorState>,
}

impl SeedMirrors {
    pub fn new(root: &str) -> Self {
        Self::with_timeout(root, 300_000)
    }

    pub fn with_timeout(root: &str, timeout_ms: u64) -> Self {
        Self {
            state: Arc::new(MirrorState {
                root: root.to_string(),
                timeout_ms,
                took: Mutex::new(HashMap::new()),
                chains: Mutex::new(HashMap::new()),
                next_chain: AtomicU64::new(0),
            }),
        }
    }

    pub fn path_for(&self, seed_path: &str) -> Option<String> {
        let name = basename(seed_path);
        let slug = mirror_slug(&name)?;
        Some(mirror_path(&self.state.root, slug))
    }

    pub fn sync(&self, seed_path: &str) -> MirrorSyncFuture {
        let key = seed_path.to_string();
        let previous = {
            let chains = self.state.chains.lock().unwrap_or_else(|e| e.into_inner());
            chains.get(&key).map(|(_, future)| future.clone())
        };
        let id = self.state.next_chain.fetch_add(1, Ordering::Relaxed);
        let state = self.state.clone();
        let run_key = key.clone();
        let cleanup_key = key.clone();
        let future = async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let result = state.sync_now(&run_key).await;
            let mut chains = state.chains.lock().unwrap_or_else(|e| e.into_inner());
            if chains
                .get(&cleanup_key)
                .is_some_and(|(current, _)| *current == id)
            {
                chains.remove(&cleanup_key);
            }
            result
        }
        .boxed()
        .shared();
        self.state
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (id, future.clone()));
        future
    }
}

impl MirrorState {
    async fn sync_now(&self, seed_path: &str) -> SyncResult {
        let name = basename(seed_path);
        let slug =
            mirror_slug(&name).ok_or_else(|| format!("no mirror takes the seed name {name}"))?;
        let mirror = mirror_path(&self.root, slug);
        let refs = crate::exec::git(
            seed_path,
            &["for-each-ref", "--format=%(objectname) %(refname)"],
        )
        .await;
        if seed_held(Some(&refs.stderr)) {
            return Ok(MirrorSync::Held);
        }
        if refs.code != 0 {
            return Err(format!("the seed's refs: {}", first_line(&refs.stderr)));
        }
        let head =
            crate::exec::git(seed_path, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await;
        if seed_held(Some(&head.stderr)) {
            return Ok(MirrorSync::Held);
        }
        if head.code != 0 {
            return Ok(MirrorSync::Empty);
        }
        let print = format!("{}\n{}", head.stdout.trim(), refs.stdout);
        let took_same = self
            .took
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(seed_path)
            .is_some_and(|last| last == &print);
        if took_same && is_mirror_async(&mirror).await {
            return Ok(MirrorSync::Same);
        }

        let tmp = make_temp_dir("canopy-mirror-").await?;
        let result = self
            .sync_from_bundle(seed_path, &mirror, &print, &tmp)
            .await;
        let cleanup = tokio::fs::remove_dir_all(&tmp).await;
        if let Err(error) = cleanup
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.to_string());
        }
        result
    }

    async fn sync_from_bundle(
        &self,
        seed_path: &str,
        mirror: &str,
        print: &str,
        tmp: &str,
    ) -> SyncResult {
        let file = join(tmp, "seed.bundle");
        let made = match bundle_now(seed_path, &file, self.timeout_ms).await? {
            BundleAttempt::Ready(bundle) => bundle,
            BundleAttempt::Held(_) => return Ok(MirrorSync::Held),
        };
        if !is_mirror_async(mirror).await {
            remove_dir_all_force(&dirname(mirror)).await?;
            tokio::fs::create_dir_all(dirname(mirror))
                .await
                .map_err(|error| error.to_string())?;
            run_mirror_git(
                "init",
                vec![
                    "init".into(),
                    "-q".into(),
                    "--bare".into(),
                    "--".into(),
                    mirror.into(),
                ],
                self.timeout_ms,
            )
            .await?;
        }
        run_mirror_git(
            "fetch",
            vec![
                "-C".into(),
                mirror.into(),
                "fetch".into(),
                "-q".into(),
                "--prune".into(),
                "--no-tags".into(),
                "--update-head-ok".into(),
                "--".into(),
                file,
                "+refs/*:refs/*".into(),
            ],
            self.timeout_ms,
        )
        .await?;
        run_mirror_git(
            "update-ref",
            vec![
                "-C".into(),
                mirror.into(),
                "update-ref".into(),
                "--no-deref".into(),
                "HEAD".into(),
                made.head,
            ],
            self.timeout_ms,
        )
        .await?;
        self.took
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(seed_path.to_string(), print.to_string());
        Ok(MirrorSync::Synced)
    }
}

async fn remove_dir_all_force(path: &str) -> Result<(), String> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

async fn run_mirror_git(what: &str, args: Vec<String>, timeout_ms: u64) -> Result<(), String> {
    let mut command = vec![
        "git".to_string(),
        "-c".to_string(),
        "gc.autoDetach=false".to_string(),
        "-c".to_string(),
        "maintenance.autoDetach=false".to_string(),
    ];
    command.extend(args);
    let result = exec(
        &command,
        &ExecOptions {
            timeout_ms: Some(timeout_ms),
            env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
            ..Default::default()
        },
    )
    .await;
    if result.code == 0 {
        Ok(())
    } else {
        Err(format!(
            "git {what} in the seed's mirror: {}",
            first_line(&result.stderr)
        ))
    }
}

async fn is_mirror_async(path: &str) -> bool {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || is_mirror(&path))
        .await
        .unwrap_or(false)
}

async fn make_temp_dir(prefix: &str) -> Result<String, String> {
    let prefix = prefix.to_string();
    tokio::task::spawn_blocking(move || make_temp_dir_blocking(&prefix))
        .await
        .map_err(|error| error.to_string())?
}

fn make_temp_dir_blocking(prefix: &str) -> Result<String, String> {
    let base = std::env::temp_dir().to_string_lossy().into_owned();
    let base = if base.len() > 1 {
        base.trim_end_matches('/').to_string()
    } else {
        base
    };
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut last = None;
    for _ in 0..100 {
        let mut bytes = [0u8; 6];
        rand::rng().fill_bytes(&mut bytes);
        let tail: String = bytes
            .iter()
            .map(|byte| LETTERS[*byte as usize % LETTERS.len()] as char)
            .collect();
        let path = join(&base, &format!("{prefix}{tail}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error.to_string()),
        }
    }
    Err(last.map_or_else(|| "mkdtemp failed".into(), |error| error.to_string()))
}

/// `isMirror()`: whether `path` is a whole bare repo canopy made: a real
/// folder, no link, with a HEAD file.
fn is_mirror(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(join(path, "HEAD")).is_ok_and(|m| m.is_file())
}

fn real(p: &str) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// `mirrorRefusal()`: why the gate must not serve canopy's mirror of the
/// seed `slug` under `root`, or None: the seed itself is gone (its mirror
/// stays), there is no mirror yet, or what is there is not the folder
/// canopy keeps (a link along the way), or not a whole repo.
pub fn mirror_refusal(root: &str, slug: &str) -> Option<String> {
    let seed = join(&join(root, SEEDS_DIR), slug);
    if !std::fs::symlink_metadata(seed).is_ok_and(|m| m.is_dir()) {
        return Some(NO_SUCH_SEED.into());
    }
    let Some(real_path) = real(&mirror_path(root, slug)) else {
        return Some("canopy has no mirror of this seed yet".into());
    };
    match real(root) {
        Some(r) if real_path == mirror_path(&r, slug) => {}
        _ => return Some("canopy's mirror of this seed is not where canopy keeps it".into()),
    }
    if !is_mirror(&real_path) {
        return Some("canopy's mirror of this seed is not a whole repository".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{ExecOptions, ExecResult, SeedGitHook, exec, set_seed_git};
    use crate::seedgit::{SEED_AWAY, SEED_TEST_LOCK, set_seed_roots};
    use std::future::Future;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct World {
        _tmp: tempfile::TempDir,
        root: String,
        seeds: String,
    }

    impl World {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(tmp.path())
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let seeds = join(&root, "_incubator");
            std::fs::create_dir_all(&seeds).unwrap();
            set_seed_roots(std::slice::from_ref(&seeds));
            Self {
                _tmp: tmp,
                root,
                seeds,
            }
        }

        async fn seed(&self, name: &str, commit: bool) -> String {
            let path = join(&self.seeds, name);
            std::fs::create_dir_all(&path).unwrap();
            run_git(&path, &["init", "-q", "-b", "main"]).await;
            if commit {
                std::fs::write(join(&path, "a.txt"), "a\n").unwrap();
                run_git(&path, &["add", "a.txt"]).await;
                run_git(
                    &path,
                    &[
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@t",
                        "commit",
                        "-qm",
                        "one",
                    ],
                )
                .await;
            }
            path
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            set_seed_roots(&[]);
        }
    }

    async fn run_git(cwd: &str, args: &[&str]) -> String {
        let mut command = vec!["git".to_string()];
        command.extend(args.iter().map(|arg| (*arg).to_string()));
        let result = exec(
            &command,
            &ExecOptions {
                cwd: Some(cwd.to_string()),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(result.code, 0, "git {args:?}: {}", result.stderr);
        result.stdout.trim().to_string()
    }

    type HookFuture = Pin<Box<dyn Future<Output = ExecResult> + Send>>;
    type HookRun =
        Arc<dyn Fn(String, Vec<String>, u64, Vec<(String, String)>) -> HookFuture + Send + Sync>;
    type HookFile = Arc<
        dyn Fn(String, Vec<String>, String, u64, Vec<(String, String)>) -> HookFuture + Send + Sync,
    >;

    struct Hook {
        run: HookRun,
        to_file: HookFile,
    }

    impl SeedGitHook for Hook {
        fn run(
            &self,
            path: String,
            args: Vec<String>,
            timeout_ms: u64,
            env: Vec<(String, String)>,
        ) -> HookFuture {
            (self.run)(path, args, timeout_ms, env)
        }

        fn to_file(
            &self,
            path: String,
            args: Vec<String>,
            file: String,
            timeout_ms: u64,
            env: Vec<(String, String)>,
        ) -> HookFuture {
            (self.to_file)(path, args, file, timeout_ms, env)
        }
    }

    struct HookGuard;

    impl Drop for HookGuard {
        fn drop(&mut self) {
            set_seed_git(None);
        }
    }

    #[tokio::test]
    async fn a_bundle_clones_to_the_seed_head_and_carries_every_branch() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("coin", true).await;
        run_git(&path, &["checkout", "-qb", "feat"]).await;
        std::fs::write(join(&path, "b.txt"), "b\n").unwrap();
        run_git(&path, &["add", "b.txt"]).await;
        run_git(
            &path,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "two",
            ],
        )
        .await;
        let file = join(&world.root, "coin.bundle");
        let bundle = bundle_seed(&path, &file, 300_000).await.unwrap();
        assert_eq!(bundle.head, run_git(&path, &["rev-parse", "HEAD"]).await);
        let clone = join(&world.root, "coin-clone");
        run_git(
            &world.root,
            &["clone", "-q", "--no-checkout", "--", &file, &clone],
        )
        .await;
        run_git(&clone, &["checkout", "-q", "--detach", &bundle.head]).await;
        assert_eq!(
            std::fs::read_to_string(join(&clone, "b.txt")).unwrap(),
            "b\n"
        );
        assert!(
            run_git(&clone, &["branch", "-r"])
                .await
                .contains("origin/main")
        );
    }

    #[tokio::test]
    async fn a_seed_without_a_commit_cannot_be_bundled() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("empty", false).await;
        let error = bundle_seed(&path, &join(&world.root, "empty.bundle"), 300_000)
            .await
            .unwrap_err();
        assert_eq!(error, "the seed has no commit yet");
    }

    #[tokio::test]
    async fn a_bundle_uses_the_seed_git_hook_for_binary_output() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("routed", true).await;
        let real = join(&world.root, "routed-real.bundle");
        run_git(&path, &["bundle", "create", &real, "--all", "HEAD"]).await;
        let asked = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let asked_in = asked.clone();
        let real_in = real.clone();
        let hook = Hook {
            run: Arc::new(|_, _, _, _| Box::pin(async { ExecResult::fail(128, "not this one") })),
            to_file: Arc::new(move |path, args, file, _, _| {
                asked_in
                    .lock()
                    .unwrap()
                    .push(std::iter::once(path).chain(args).collect::<Vec<_>>());
                std::fs::copy(&real_in, &file).unwrap();
                Box::pin(async { ExecResult::default() })
            }),
        };
        set_seed_git(Some(Arc::new(hook)));
        let _hook_guard = HookGuard;
        let bundle = bundle_seed(&path, &join(&world.root, "routed.bundle"), 300_000)
            .await
            .unwrap();
        assert_eq!(bundle.head, run_git(&path, &["rev-parse", "HEAD"]).await);
        assert_eq!(
            *asked.lock().unwrap(),
            vec![vec![
                path,
                "bundle".into(),
                "create".into(),
                "-".into(),
                "--all".into(),
                "HEAD".into(),
            ]]
        );
    }

    #[tokio::test]
    async fn a_held_seed_bundle_retries_after_the_runner_returns() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("held", true).await;
        let real = join(&world.root, "held-real.bundle");
        run_git(&path, &["bundle", "create", &real, "--all", "HEAD"]).await;
        let tries = Arc::new(AtomicUsize::new(0));
        let tries_in = tries.clone();
        let real_in = real.clone();
        let hook = Hook {
            run: Arc::new(|_, _, _, _| Box::pin(async { ExecResult::fail(128, "not this one") })),
            to_file: Arc::new(move |_, _, file, _, _| {
                if tries_in.fetch_add(1, Ordering::SeqCst) == 0 {
                    Box::pin(async { ExecResult::fail(128, SEED_AWAY) })
                } else {
                    std::fs::copy(&real_in, &file).unwrap();
                    Box::pin(async { ExecResult::default() })
                }
            }),
        };
        set_seed_git(Some(Arc::new(hook)));
        let _hook_guard = HookGuard;
        bundle_seed(&path, &join(&world.root, "held.bundle"), 300_000)
            .await
            .unwrap();
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_seed_with_a_dangerous_config_is_refused_before_git_runs() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("hostile", true).await;
        let marker = join(&world.root, "ran");
        run_git(
            &path,
            &["config", "core.fsmonitor", &format!("touch {marker}")],
        )
        .await;
        let error = bundle_seed(&path, &join(&world.root, "hostile.bundle"), 300_000)
            .await
            .unwrap_err();
        assert!(error.contains("core.fsmonitor"));
        assert!(!Path::new(&marker).exists());
    }

    #[tokio::test]
    async fn a_mirror_tracks_refs_and_head_and_is_rebuilt_when_removed() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("mirrored", true).await;
        run_git(&path, &["branch", "side"]).await;
        let bundles = Arc::new(AtomicUsize::new(0));
        let bundles_in = bundles.clone();
        let hook = Hook {
            run: Arc::new(|path, args, timeout_ms, env| {
                Box::pin(async move {
                    let mut command = vec!["git".to_string(), "-C".to_string(), path];
                    command.extend(args);
                    exec(
                        &command,
                        &ExecOptions {
                            timeout_ms: Some(timeout_ms),
                            env,
                            ..Default::default()
                        },
                    )
                    .await
                })
            }),
            to_file: Arc::new(move |path, args, file, timeout_ms, env| {
                bundles_in.fetch_add(1, Ordering::SeqCst);
                let mut command = vec!["git".to_string(), "-C".to_string(), path];
                command.extend(args.into_iter().map(
                    |arg| {
                        if arg == "-" { file.clone() } else { arg }
                    },
                ));
                Box::pin(async move {
                    exec(
                        &command,
                        &ExecOptions {
                            timeout_ms: Some(timeout_ms),
                            env,
                            ..Default::default()
                        },
                    )
                    .await
                })
            }),
        };
        set_seed_git(Some(Arc::new(hook)));
        let _hook_guard = HookGuard;
        let mirrors = SeedMirrors::new(&world.root);
        assert_eq!(mirrors.sync(&path).await.unwrap(), MirrorSync::Synced);
        let mirror = mirror_path(&world.root, "mirrored");
        assert_eq!(mirror, join(&world.root, ".canopy-mirrors/mirrored/.git"));
        assert_eq!(
            run_git(
                &mirror,
                &["for-each-ref", "--format=%(objectname) %(refname)"]
            )
            .await,
            run_git(
                &path,
                &["for-each-ref", "--format=%(objectname) %(refname)"]
            )
            .await
        );
        assert_eq!(
            run_git(&mirror, &["rev-parse", "HEAD"]).await,
            run_git(&path, &["rev-parse", "HEAD"]).await
        );
        let symbolic = exec(
            &[
                "git".to_string(),
                "-C".to_string(),
                mirror.clone(),
                "symbolic-ref".to_string(),
                "-q".to_string(),
                "HEAD".to_string(),
            ],
            &ExecOptions::default(),
        )
        .await;
        assert_ne!(symbolic.code, 0);
        assert_eq!(mirror_refusal(&world.root, "mirrored"), None);
        assert_eq!(mirrors.sync(&path).await.unwrap(), MirrorSync::Same);
        assert_eq!(bundles.load(Ordering::SeqCst), 1);

        run_git(&path, &["branch", "-D", "side"]).await;
        run_git(
            &path,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "two",
            ],
        )
        .await;
        assert_eq!(mirrors.sync(&path).await.unwrap(), MirrorSync::Synced);
        assert_eq!(
            run_git(
                &mirror,
                &["for-each-ref", "--format=%(objectname) %(refname)"]
            )
            .await,
            run_git(
                &path,
                &["for-each-ref", "--format=%(objectname) %(refname)"]
            )
            .await
        );
        assert_eq!(
            run_git(&mirror, &["rev-parse", "HEAD"]).await,
            run_git(&path, &["rev-parse", "HEAD"]).await
        );

        std::fs::remove_dir_all(join(&world.root, ".canopy-mirrors/mirrored")).unwrap();
        assert_eq!(
            mirror_refusal(&world.root, "mirrored").as_deref(),
            Some("canopy has no mirror of this seed yet")
        );
        assert_eq!(mirrors.sync(&path).await.unwrap(), MirrorSync::Synced);
        assert_eq!(
            run_git(&mirror, &["rev-parse", "HEAD"]).await,
            run_git(&path, &["rev-parse", "HEAD"]).await
        );
        assert_eq!(bundles.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn an_empty_or_held_seed_leaves_its_mirror_untouched() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let empty = world.seed("bare-seed", false).await;
        let mirrors = SeedMirrors::new(&world.root);
        assert_eq!(mirrors.sync(&empty).await.unwrap(), MirrorSync::Empty);
        assert_eq!(
            mirror_refusal(&world.root, "bare-seed").as_deref(),
            Some("canopy has no mirror of this seed yet")
        );

        let path = world.seed("held-mirror", true).await;
        let hook = Hook {
            run: Arc::new(|_, _, _, _| Box::pin(async { ExecResult::fail(128, SEED_AWAY) })),
            to_file: Arc::new(|_, _, _, _, _| Box::pin(async { ExecResult::fail(128, SEED_AWAY) })),
        };
        set_seed_git(Some(Arc::new(hook)));
        let _hook_guard = HookGuard;
        assert_eq!(mirrors.sync(&path).await.unwrap(), MirrorSync::Held);
        assert_eq!(
            mirror_refusal(&world.root, "held-mirror").as_deref(),
            Some("canopy has no mirror of this seed yet")
        );
    }

    #[tokio::test]
    async fn syncs_for_one_seed_are_serialized_and_later_ones_reuse_the_mirror() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("queued", true).await;
        let in_flight = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let in_flight_in = in_flight.clone();
        let most_in = most.clone();
        let hook = Hook {
            run: Arc::new(move |path, args, timeout_ms, env| {
                let in_flight = in_flight_in.clone();
                let most = most_in.clone();
                Box::pin(async move {
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let mut command = vec!["git".to_string(), "-C".to_string(), path];
                    command.extend(args);
                    let result = exec(
                        &command,
                        &ExecOptions {
                            timeout_ms: Some(timeout_ms),
                            env,
                            ..Default::default()
                        },
                    )
                    .await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    result
                })
            }),
            to_file: Arc::new(|path, args, file, timeout_ms, env| {
                let mut command = vec!["git".to_string(), "-C".to_string(), path];
                command.extend(args.into_iter().map(
                    |arg| {
                        if arg == "-" { file.clone() } else { arg }
                    },
                ));
                Box::pin(async move {
                    exec(
                        &command,
                        &ExecOptions {
                            timeout_ms: Some(timeout_ms),
                            env,
                            ..Default::default()
                        },
                    )
                    .await
                })
            }),
        };
        set_seed_git(Some(Arc::new(hook)));
        let _hook_guard = HookGuard;
        let mirrors = SeedMirrors::new(&world.root);
        let first = mirrors.sync(&path);
        let second = mirrors.sync(&path);
        let third = mirrors.sync(&path);
        assert_eq!(
            tokio::join!(first, second, third),
            (
                Ok(MirrorSync::Synced),
                Ok(MirrorSync::Same),
                Ok(MirrorSync::Same)
            )
        );
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_gone_seed_is_not_served_from_its_old_mirror() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("removed", true).await;
        assert_eq!(
            SeedMirrors::new(&world.root).sync(&path).await.unwrap(),
            MirrorSync::Synced
        );
        assert_eq!(mirror_refusal(&world.root, "removed"), None);
        std::fs::remove_dir_all(&path).unwrap();
        assert_eq!(
            mirror_refusal(&world.root, "removed").as_deref(),
            Some("there is no such seed")
        );
        symlink(join(&world.root, "elsewhere"), &path).unwrap();
        assert_eq!(
            mirror_refusal(&world.root, "removed").as_deref(),
            Some("there is no such seed")
        );
    }

    #[tokio::test]
    async fn a_mirror_symlink_is_refused_when_it_resolves_elsewhere() {
        let _lock = SEED_TEST_LOCK.lock().await;
        let world = World::new();
        let path = world.seed("linked", true).await;
        let elsewhere = join(&world.root, "elsewhere");
        assert_eq!(
            SeedMirrors::new(&elsewhere).sync(&path).await.unwrap(),
            MirrorSync::Synced
        );
        std::fs::create_dir_all(join(&world.root, MIRRORS_DIR)).unwrap();
        symlink(
            join(&elsewhere, ".canopy-mirrors/linked"),
            join(&world.root, ".canopy-mirrors/linked"),
        )
        .unwrap();
        assert_eq!(
            mirror_refusal(&world.root, "linked").as_deref(),
            Some("canopy's mirror of this seed is not where canopy keeps it")
        );
    }

    #[test]
    fn bundle_head_reads_heads_and_rejects_other_lines() {
        let sha = "a".repeat(40);
        assert_eq!(
            bundle_head(&format!("{} refs/heads/main\n{sha} HEAD\n", "b".repeat(40))),
            Some(sha.clone())
        );
        assert_eq!(bundle_head(&format!("{sha} refs/heads/HEAD\n")), None);
        assert_eq!(bundle_head("nothead HEAD\n"), None);
        assert_eq!(bundle_head(""), None);
    }

    #[test]
    fn a_slug_is_one_plain_segment_that_is_not_a_git_name() {
        assert_eq!(mirror_slug("coin"), Some("coin"));
        assert_eq!(mirror_slug("Coin.v2_x-y"), Some("Coin.v2_x-y"));
        for bad in ["", ".dot", "-x", "a/b", "coin.git", "a b"] {
            assert_eq!(mirror_slug(bad), None, "{bad}");
        }
        assert_eq!(
            mirror_path("/home/eric/dev", "coin"),
            "/home/eric/dev/.canopy-mirrors/coin/.git"
        );
    }

    #[test]
    fn a_mirror_is_served_only_while_its_seed_is_there_and_it_is_whole() {
        let ws = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(ws.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(mirror_refusal(&root, "coin").as_deref(), Some(NO_SUCH_SEED));
        std::fs::create_dir_all(join(&root, "_incubator/coin")).unwrap();
        assert_eq!(
            mirror_refusal(&root, "coin").as_deref(),
            Some("canopy has no mirror of this seed yet")
        );
        let mirror = mirror_path(&root, "coin");
        std::fs::create_dir_all(&mirror).unwrap();
        assert_eq!(
            mirror_refusal(&root, "coin").as_deref(),
            Some("canopy's mirror of this seed is not a whole repository")
        );
        std::fs::write(join(&mirror, "HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(mirror_refusal(&root, "coin"), None);
    }
}
