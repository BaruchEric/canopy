//! Where a renovate or extend seed comes from (`src/core/seedsource.ts`, spec
//! amendment 6, rulings 1, 2, 3 and 7): an extend's target resolved to one of
//! the user's own GitHub repos, a renovate upstream's license as GitHub reads
//! it, and the rebuild that swaps the notes-only seed scout worked in for a
//! clone of the source.
//! The clone is made in canopy's own process under `.canopy-making`, which no
//! stage reads; the old seed is read only through its bundle and `read_seed`.

use crate::clips::js_slice;
use crate::exec::{ExecOptions, ExecResult, exec as real_exec, first_line};
use crate::fserr::{bun_message, bun_rename_message};
use crate::pathx::{JS_S, basename, dirname, join, js_trim};
use crate::scan::SEEDS_DIR;
use crate::seed::{
    MAKING_DIR, QUIET_POLL, commit_seed, drop_agent_settings, drop_upstream_notes, in_quiet_seed,
    read_seed, write_seed,
};
use crate::seedgit::SEED_QUIET_MAX;
use crate::seedmirror::bundle_seed;
use crate::sprout::{GithubRepo, github_repo, url_without_secret};
use crate::types::{LAUNCH_SOURCE, Repo, now_ms};
use rand::Rng as _;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::future::Future;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

const NO_HOOKS: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
];

static HTTP_USERINFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)(https?://)[^@/{JS_S}]+@")).unwrap());

/// Every note of the incubator's own in a seed (`NOTE_FILES` in `sprout.ts`).
pub const NOTE_FILES: &[&str] = &[
    ".canopy/brief.md",
    ".canopy/intent.md",
    ".canopy/inputs.md",
    ".canopy/answers.md",
    ".canopy/questions.json",
    ".canopy/research.md",
    ".canopy/pick.json",
    ".canopy/eval.md",
    ".canopy/smoke.md",
    ".canopy/accept.md",
    ".canopy/retro.md",
    ".canopy/advice.json",
];

/// what an extend seed keeps out of git: every note of canopy's is a plain file there
pub const EXTEND_EXCLUDE: &str = "\n# canopy's incubator notes, never on the branch\n/.canopy/\n";

/// where a seed is rebuilt: beside where `make_seed` builds one, its own name
pub fn rework_path(seed_path: &str, id: &str) -> String {
    join(
        &join(&dirname(&dirname(seed_path)), MAKING_DIR),
        &format!("{}.{id}.rework", basename(seed_path)),
    )
}

fn is_seed_repo_id(id: &str) -> bool {
    id.starts_with(&format!("{SEEDS_DIR}/"))
}

fn github_url(r: &GithubRepo) -> String {
    format!("https://github.com/{}/{}.git", r.owner, r.name)
}

fn extend_branch(slug: &str) -> String {
    format!("new/{slug}")
}

fn tail(r: &ExecResult) -> String {
    let raw = if r.stderr.is_empty() {
        &r.stdout
    } else {
        &r.stderr
    };
    let line = first_line(raw);
    let clean = HTTP_USERINFO.replace_all(&line, "$1");
    js_slice(&clean, 300)
}

/// an extend target as canopy resolved it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtendTarget {
    pub repo_id: String,
    /// the https remote canopy clones and pushes through, no userinfo
    pub remote: String,
    pub owner: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RebuildKind {
    Renovate,
    Extend,
}

/// The source a renovate or extend seed was rebuilt from (amendment 6,
/// ruling 2). Set once, so a resume or a restart never rebuilds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SproutWork {
    Renovate {
        from: String,
        base: String,
        at: i64,
    },
    Extend {
        from: String,
        base: String,
        target: String,
        remote: String,
        branch: String,
        at: i64,
    },
}

impl SproutWork {
    pub const fn kind(&self) -> RebuildKind {
        match self {
            Self::Renovate { .. } => RebuildKind::Renovate,
            Self::Extend { .. } => RebuildKind::Extend,
        }
    }
}

/// A rebuild at its swap: what the seed is being rebuilt as, and the HEAD
/// the rebuilt seed has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRework {
    pub work: SproutWork,
    pub head: String,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type SwappingHook =
    Arc<dyn Fn(PendingRework) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

pub struct RebuildSpec {
    pub kind: RebuildKind,
    pub seed_path: String,
    pub id: String,
    pub slug: String,
    /// the https url cloned: the upstream, or the extend target's remote
    pub from: String,
    /// an extend's target repo id
    pub target: Option<String>,
    /// the last attempt's swap, as the sprout's record kept it: a restart cut
    /// that attempt short after the swap began (ruling 22)
    pub pending: Option<PendingRework>,
    /// told just before the swap, and awaited, so the record holds it first
    pub swapping: Option<SwappingHook>,
}

pub type ExecFn =
    Arc<dyn Fn(Vec<String>, ExecOptions) -> BoxFuture<'static, ExecResult> + Send + Sync>;
pub type BundleFn =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;
pub type QuietOp = Box<dyn FnOnce() -> BoxFuture<'static, Result<(), String>> + Send>;
pub type QuietFn =
    Arc<dyn Fn(String, QuietOp) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
pub type OwnersFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<String>, String>> + Send + Sync>;

pub type CloneUrlFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
pub type CommittedFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SeedSourceDeps {
    pub exec: Option<ExecFn>,
    /// the scan's repos now
    pub repos: Arc<dyn Fn() -> Vec<Repo> + Send + Sync>,
    /// canopy's name in its own commits
    pub self_name: String,
    /// the seed as a bundle in `file`, returning its HEAD; `bundle_seed` unless a test says
    pub bundle: Option<BundleFn>,
    /// where a url is cloned from; the url itself unless a test maps it to a fixture
    pub clone_url: Option<CloneUrlFn>,
    /// runs an op while the seed is quiet; `in_quiet_seed` unless a test says
    pub quiet: Option<QuietFn>,
    /// hears of a seed canopy changed (the server syncs its mirror)
    pub committed: Option<CommittedFn>,
    /// GitHub owners besides the gh login whose repos an extend may target
    pub owners: Option<OwnersFn>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

pub struct SeedSource {
    deps: SeedSourceDeps,
}

pub fn seed_source(deps: SeedSourceDeps) -> SeedSource {
    SeedSource { deps }
}

fn rm_rf_force(path: &str) -> Result<(), String> {
    let Ok(st) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let res = if st.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match res {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(bun_message(&e, "rm", path)),
    }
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
            .map(|b| LETTERS[*b as usize % LETTERS.len()] as char)
            .collect();
        let path = join(&base, &format!("{prefix}{tail}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(bun_message(&e, "mkdtemp", &path)),
        }
    }
    Err(last.map_or_else(|| "mkdtemp failed".into(), |e| e.to_string()))
}

async fn make_temp_dir(prefix: &str) -> Result<String, String> {
    let prefix = prefix.to_string();
    tokio::task::spawn_blocking(move || make_temp_dir_blocking(&prefix))
        .await
        .map_err(|e| e.to_string())?
}

async fn lstat_exists(path: &str) -> bool {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || std::fs::symlink_metadata(&path).is_ok())
        .await
        .unwrap_or(false)
}

impl SeedSource {
    async fn run(&self, cmd: Vec<String>, opts: ExecOptions) -> ExecResult {
        match &self.deps.exec {
            Some(f) => f(cmd, opts).await,
            None => real_exec(&cmd, &opts).await,
        }
    }

    async fn bundle(&self, seed_path: &str, file: &str) -> Result<String, String> {
        match &self.deps.bundle {
            Some(f) => f(seed_path.to_string(), file.to_string()).await,
            None => bundle_seed(seed_path, file, 300_000).await.map(|b| b.head),
        }
    }

    async fn run_quiet(
        &self,
        seed_path: &str,
        op: impl FnOnce() -> BoxFuture<'static, Result<(), String>> + Send + 'static,
    ) -> Result<(), String> {
        match &self.deps.quiet {
            Some(q) => q(seed_path.to_string(), Box::new(op)).await,
            None => {
                // Default in_quiet_seed runs the rename once the seed is quiet.
                let mut cell = Some(op);
                in_quiet_seed(
                    seed_path,
                    || cell.take().expect("quiet swap op called once")(),
                    SEED_QUIET_MAX,
                    QUIET_POLL,
                )
                .await
            }
        }
    }

    fn now(&self) -> i64 {
        match &self.deps.now {
            Some(f) => f(),
            None => now_ms(),
        }
    }

    /// `gh api repos/<owner>/<name>`, parsed
    async fn repo_meta(&self, r: &GithubRepo) -> Result<Map<String, Value>, String> {
        let got = self
            .run(
                vec![
                    "gh".into(),
                    "api".into(),
                    format!("repos/{}/{}", r.owner, r.name),
                ],
                ExecOptions {
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await;
        if got.code != 0 {
            return Err(format!(
                "gh cannot read github.com/{}/{}: {}",
                r.owner,
                r.name,
                tail(&got)
            ));
        }
        let parsed = serde_json::from_str::<Value>(&got.stdout).ok();
        match parsed {
            Some(Value::Object(map)) => Ok(map),
            _ => Err(format!(
                "gh answered github.com/{}/{} with something that is not a repo",
                r.owner, r.name
            )),
        }
    }

    /// the gh login's own name on GitHub
    async fn gh_login(&self) -> Result<String, String> {
        let got = self
            .run(
                vec!["gh".into(), "api".into(), "user".into()],
                ExecOptions {
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await;
        if got.code != 0 {
            return Err(format!(
                "gh cannot say who it is logged in as: {}",
                tail(&got)
            ));
        }
        let parsed = serde_json::from_str::<Value>(&got.stdout).ok();
        let login = parsed
            .as_ref()
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("login"))
            .and_then(Value::as_str);
        match login {
            Some(s) if !s.is_empty() => Ok(s.to_string()),
            _ => Err("gh answered with no login".into()),
        }
    }

    /// the one repo `target` names: its id, else a folder name exactly one repo has
    fn find_repo(&self, target: &str) -> Result<Repo, String> {
        let repos = (self.deps.repos)();
        if let Some(by_id) = repos.iter().find(|r| r.id == target) {
            return Ok(by_id.clone());
        }
        let named: Vec<&Repo> = repos.iter().filter(|r| basename(&r.id) == target).collect();
        if named.len() == 1 {
            return Ok(named[0].clone());
        }
        if named.len() > 1 {
            let ids: Vec<&str> = named.iter().map(|r| r.id.as_str()).collect();
            return Err(format!(
                "{target} names {} repos ({}); an extend names one by its id",
                named.len(),
                ids.join(", ")
            ));
        }
        Err(format!("no repo in the workspace is {target}"))
    }

    /// HEAD of a folder canopy made itself under `.canopy-making`, or None
    async fn head_in(&self, dir: &str) -> Option<String> {
        if !lstat_exists(dir).await {
            return None;
        }
        let mut cmd: Vec<String> = vec!["git".into()];
        cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
        cmd.extend([
            "-C".into(),
            dir.to_string(),
            "rev-parse".into(),
            "--verify".into(),
            "-q".into(),
            "HEAD^{commit}".into(),
        ]);
        let r = self
            .run(
                cmd,
                ExecOptions {
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await;
        (r.code == 0).then(|| r.stdout.trim().to_string())
    }

    /// Puts the seed path right after a restart cut a swap short: the rebuilt
    /// seed moved in when it waited between the renames, else the old seed
    /// back. True when the seed in place is the rebuilt one, read through its
    /// bundle, never by running git in it.
    async fn settle(
        &self,
        spec: &RebuildSpec,
        p: &PendingRework,
        work: &str,
        old: &str,
    ) -> Result<bool, String> {
        if p.work.kind() != spec.kind {
            return Ok(false);
        }
        if !lstat_exists(&spec.seed_path).await {
            if self.head_in(work).await.as_deref() == Some(p.head.as_str()) {
                let src = work.to_string();
                let dst = spec.seed_path.clone();
                tokio::task::spawn_blocking(move || {
                    std::fs::rename(&src, &dst).map_err(|e| bun_rename_message(&e, &src, &dst))
                })
                .await
                .map_err(|e| e.to_string())??;
            } else if lstat_exists(old).await {
                let src = old.to_string();
                let dst = spec.seed_path.clone();
                tokio::task::spawn_blocking(move || {
                    std::fs::rename(&src, &dst).map_err(|e| bun_rename_message(&e, &src, &dst))
                })
                .await
                .map_err(|e| e.to_string())??;
            } else {
                return Err(
                    "the seed is gone, and neither the rebuilt one nor the old one is there to put back"
                        .into(),
                );
            }
        }
        let scratch = make_temp_dir("canopy-rework-").await?;
        let bundle_file = join(&scratch, "seed.bundle");
        let head_res = self.bundle(&spec.seed_path, &bundle_file).await;
        let scratch_clean = scratch.clone();
        let _ = tokio::task::spawn_blocking(move || rm_rf_force(&scratch_clean)).await;
        let head = head_res?;
        if head != p.head {
            return Ok(false);
        }
        let old_owned = old.to_string();
        let work_owned = work.to_string();
        tokio::task::spawn_blocking(move || {
            rm_rf_force(&old_owned)?;
            rm_rf_force(&work_owned)
        })
        .await
        .map_err(|e| e.to_string())??;
        if let Some(ref cb) = self.deps.committed {
            cb(&spec.seed_path);
        }
        Ok(true)
    }

    /// the user's own repo an extend pick names; errors with the park reason
    pub async fn extend_target(&self, target: &str) -> Result<ExtendTarget, String> {
        let t = js_trim(target);
        if t.is_empty() {
            return Err("an extend pick names no repo".into());
        }
        let repo = self.find_repo(t)?;
        let id = repo.id.clone();
        if repo.source != LAUNCH_SOURCE || repo.host.is_some() || repo.forge.is_some() {
            return Err(format!(
                "{id} is not a repo on this machine's own workspace"
            ));
        }
        if id == "." || is_seed_repo_id(&id) {
            return Err(format!("{id} is not one of your projects"));
        }
        if id.split('/').any(|part| part.starts_with('.')) {
            return Err(format!("{id} is under a dot folder"));
        }
        let mut cmd: Vec<String> = vec!["git".into()];
        cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
        cmd.extend([
            "-C".into(),
            repo.path.clone(),
            "remote".into(),
            "get-url".into(),
            "origin".into(),
        ]);
        let origin = self
            .run(
                cmd,
                ExecOptions {
                    timeout_ms: Some(30_000),
                    env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
                    ..Default::default()
                },
            )
            .await;
        if origin.code != 0 {
            return Err(format!(
                "{id} has no origin remote, so there is nowhere to push its branch"
            ));
        }
        let Some(gh) = github_repo(js_trim(&origin.stdout)) else {
            return Err(format!("{id}'s origin is not a github.com repo"));
        };
        let meta = self.repo_meta(&gh).await?;
        if meta.get("archived") == Some(&Value::Bool(true)) {
            return Err(format!("github.com/{}/{} is archived", gh.owner, gh.name));
        }
        let can_push = meta
            .get("permissions")
            .and_then(Value::as_object)
            .and_then(|p| p.get("push"))
            == Some(&Value::Bool(true));
        if !can_push {
            return Err(format!(
                "the gh login cannot push to github.com/{}/{}, so it is not yours to extend",
                gh.owner, gh.name
            ));
        }
        // where GitHub says the repo is now (a rename or a transfer redirects), by its own words
        let owner_login = meta
            .get("owner")
            .and_then(Value::as_object)
            .and_then(|o| o.get("login"))
            .and_then(Value::as_str);
        let name_str = meta.get("name").and_then(Value::as_str);
        let now = match (owner_login, name_str) {
            (Some(o), Some(n)) => github_repo(&format!("https://github.com/{o}/{n}")),
            _ => None,
        };
        let Some(now) = now else {
            return Err(format!(
                "gh answered github.com/{}/{} with no owner and name",
                gh.owner, gh.name
            ));
        };
        // push rights are not ownership: an employer's repo the token can push is not the user's to extend
        let login = self.gh_login().await?;
        let extra_owners = match &self.deps.owners {
            Some(f) => f().await?,
            None => Vec::new(),
        };
        let mut allowed: HashSet<String> = HashSet::new();
        allowed.insert(login.to_lowercase());
        for o in extra_owners {
            allowed.insert(o.to_lowercase());
        }
        if !allowed.contains(&now.owner.to_lowercase()) {
            return Err(format!(
                "github.com/{}/{} belongs to {}, not the gh login {}; add {} to extendOwners in canopy's config to extend its repos",
                now.owner, now.name, now.owner, login, now.owner
            ));
        }
        Ok(ExtendTarget {
            repo_id: id,
            remote: github_url(&now),
            owner: now.owner,
            name: now.name,
        })
    }

    /// the SPDX id GitHub names for a github.com repo, or None for none or
    /// NOASSERTION; errors for a url off github.com or a failed read
    pub async fn upstream_license(&self, url: &str) -> Result<Option<String>, String> {
        let gh = github_repo(url);
        let Some(gh) = gh.filter(|_| url.starts_with("https://")) else {
            return Err(format!(
                "a renovate upstream must be a github.com repo, not {}",
                url_without_secret(url)
            ));
        };
        let meta = self.repo_meta(&gh).await?;
        let spdx = meta
            .get("license")
            .and_then(Value::as_object)
            .and_then(|l| l.get("spdx_id"))
            .and_then(Value::as_str);
        match spdx {
            Some(s) if !js_trim(s).is_empty() && s != "NOASSERTION" => {
                Ok(Some(js_trim(s).to_string()))
            }
            _ => Ok(None),
        }
    }

    /// the seed rebuilt from the source in place, and what it was built from
    pub async fn rebuild(&self, spec: RebuildSpec) -> Result<SproutWork, String> {
        let work = rework_path(&spec.seed_path, &spec.id);
        let old = format!("{work}.old");
        // a restart after the swap began: finish it, or take the seed back,
        // before anything is removed, and a seed already rebuilt is kept
        if let Some(ref p) = spec.pending
            && self.settle(&spec, p, &work, &old).await?
        {
            return Ok(p.work.clone());
        }
        // what a rebuild a restart cut short left behind
        let work_prep = work.clone();
        let old_prep = old.clone();
        tokio::task::spawn_blocking(move || {
            rm_rf_force(&work_prep)?;
            rm_rf_force(&old_prep)?;
            let parent = dirname(&work_prep);
            std::fs::create_dir_all(&parent).map_err(|e| bun_message(&e, "mkdir", &parent))
        })
        .await
        .map_err(|e| e.to_string())??;

        let scratch = make_temp_dir("canopy-rework-").await?;
        let res = self.rebuild_inner(&spec, &work, &old, &scratch).await;
        if res.is_err() && lstat_exists(&work).await {
            let work_clean = work.clone();
            let _ = tokio::task::spawn_blocking(move || rm_rf_force(&work_clean)).await;
        }
        let scratch_clean = scratch.clone();
        let _ = tokio::task::spawn_blocking(move || rm_rf_force(&scratch_clean)).await;
        res
    }

    async fn git_in_work(&self, work: &str, what: &str, args: &[&str]) -> Result<String, String> {
        let mut cmd: Vec<String> = vec!["git".into()];
        cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
        cmd.extend(["-C".into(), work.to_string()]);
        cmd.extend(args.iter().map(|s| (*s).to_string()));
        let r = self
            .run(
                cmd,
                ExecOptions {
                    timeout_ms: Some(600_000),
                    env: vec![
                        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                        ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
                    ],
                    ..Default::default()
                },
            )
            .await;
        if r.code != 0 {
            return Err(format!("git {what}: {}", tail(&r)));
        }
        Ok(r.stdout.trim().to_string())
    }

    async fn rebuild_inner(
        &self,
        spec: &RebuildSpec,
        work: &str,
        old: &str,
        scratch: &str,
    ) -> Result<SproutWork, String> {
        let source = match &self.deps.clone_url {
            Some(f) => f(&spec.from),
            None => spec.from.clone(),
        };
        let mut clone_cmd: Vec<String> = vec!["git".into()];
        clone_cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
        clone_cmd.extend([
            "clone".into(),
            "--quiet".into(),
            "--".into(),
            source.clone(),
            work.to_string(),
        ]);
        let cloned = self
            .run(
                clone_cmd,
                ExecOptions {
                    timeout_ms: Some(600_000),
                    env: vec![
                        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                        ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
                    ],
                    ..Default::default()
                },
            )
            .await;
        if cloned.code != 0 {
            let clean = url_without_secret(&spec.from);
            let msg = tail(&cloned).replace(&source, &clean);
            return Err(format!("git clone of {clean} failed: {msg}"));
        }

        let base = self
            .git_in_work(
                work,
                "rev-parse",
                &["rev-parse", "--verify", "HEAD^{commit}"],
            )
            .await?;
        let branch = extend_branch(&spec.slug);
        if spec.kind == RebuildKind::Extend {
            let mut ls_args = vec!["--literal-pathspecs", "ls-files", "--"];
            ls_args.extend(NOTE_FILES.iter().copied());
            let tracked = self.git_in_work(work, "ls-files", &ls_args).await?;
            if !tracked.is_empty() {
                return Err(format!(
                    "the target already tracks {}, where canopy keeps its notes",
                    first_line(&tracked)
                ));
            }
            let was = self
                .git_in_work(work, "symbolic-ref", &["symbolic-ref", "--short", "HEAD"])
                .await?;
            self.git_in_work(work, "checkout", &["checkout", "-q", "-b", &branch])
                .await?;
            self.git_in_work(work, "branch", &["branch", "-q", "-D", &was])
                .await?;
            // no origin: a stage's push has nowhere to go (amendment 2, ruling 12)
            self.git_in_work(work, "remote", &["remote", "remove", "origin"])
                .await?;
            let work_owned = work.to_string();
            tokio::task::spawn_blocking(move || {
                let info = join(&work_owned, ".git/info");
                std::fs::create_dir_all(&info).map_err(|e| bun_message(&e, "mkdir", &info))?;
                let exclude = join(&info, "exclude");
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&exclude)
                    .map_err(|e| bun_message(&e, "open", &exclude))?;
                f.write_all(EXTEND_EXCLUDE.as_bytes())
                    .map_err(|e| bun_message(&e, "write", &exclude))
            })
            .await
            .map_err(|e| e.to_string())??;
        } else {
            self.git_in_work(work, "remote", &["remote", "rename", "origin", "upstream"])
                .await?;
            let clean = url_without_secret(&spec.from);
            self.git_in_work(work, "remote", &["remote", "set-url", "upstream", &clean])
                .await?;
            drop_agent_settings(work, &self.deps.self_name).await?;
            drop_upstream_notes(work, &self.deps.self_name).await?;
        }

        // the notes-only seed's history, from its bundle, never its path
        let file = join(scratch, "seed.bundle");
        let head = self.bundle(&spec.seed_path, &file).await?;
        let refspec = format!("{head}:refs/heads/incubator/notes");
        self.git_in_work(
            work,
            "fetch",
            &["fetch", "-q", "--no-tags", "--", &file, &refspec],
        )
        .await?;

        let seed_path_owned = spec.seed_path.clone();
        let work_owned = work.to_string();
        let notes = tokio::task::spawn_blocking(move || {
            let src_root = Path::new(&seed_path_owned);
            let dst_root = Path::new(&work_owned);
            let mut copied = Vec::new();
            for &rel in NOTE_FILES {
                let Some(text) = read_seed(src_root, rel)? else {
                    continue;
                };
                write_seed(dst_root, rel, &text)?;
                copied.push(rel.to_string());
            }
            Ok::<Vec<String>, String>(copied)
        })
        .await
        .map_err(|e| e.to_string())??;

        if spec.kind == RebuildKind::Renovate {
            commit_seed(
                work,
                &notes,
                "seed: the incubator's notes",
                &self.deps.self_name,
            )
            .await?;
        }

        let at = self.now();
        let result = match spec.kind {
            RebuildKind::Renovate => SproutWork::Renovate {
                from: url_without_secret(&spec.from),
                base,
                at,
            },
            RebuildKind::Extend => SproutWork::Extend {
                from: spec.from.clone(),
                base,
                target: spec.target.clone().unwrap_or_default(),
                remote: spec.from.clone(),
                branch,
                at,
            },
        };

        // on the record before the swap, so a restart in it can tell what is in place
        if let Some(ref swapping) = spec.swapping {
            let new_head = self
                .git_in_work(
                    work,
                    "rev-parse",
                    &["rev-parse", "--verify", "HEAD^{commit}"],
                )
                .await?;
            swapping(PendingRework {
                work: result.clone(),
                head: new_head,
            })
            .await?;
        }

        let seed_swap = spec.seed_path.clone();
        let old_swap = old.to_string();
        let work_swap = work.to_string();
        self.run_quiet(&spec.seed_path, move || {
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    // a rename onto what is there would fail or nest, so the seed steps aside first
                    std::fs::rename(&seed_swap, &old_swap)
                        .map_err(|e| bun_rename_message(&e, &seed_swap, &old_swap))?;
                    if let Err(e) = std::fs::rename(&work_swap, &seed_swap) {
                        let _ = std::fs::rename(&old_swap, &seed_swap);
                        return Err(bun_rename_message(&e, &work_swap, &seed_swap));
                    }
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?
            })
        })
        .await?;

        let old_clean = old.to_string();
        tokio::task::spawn_blocking(move || rm_rf_force(&old_clean))
            .await
            .map_err(|e| e.to_string())??;

        if let Some(ref cb) = self.deps.committed {
            cb(&spec.seed_path);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;
    use std::process::Command;
    use std::sync::Mutex;

    const ID: &str = "sp_0123456789ab";

    fn sh(cwd: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn repo_with(dir: &str, files: &[(&str, &str)], origin: Option<&str>) -> String {
        std::fs::create_dir_all(dir).unwrap();
        sh(dir, &["init", "-q"]);
        for (rel, text) in files {
            let full = join(dir, rel);
            std::fs::create_dir_all(dirname(&full)).unwrap();
            std::fs::write(&full, text).unwrap();
        }
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-q", "-m", "first"]);
        if let Some(o) = origin {
            sh(dir, &["remote", "add", "origin", o]);
        }
        dir.to_string()
    }

    fn mk_repo(id: &str, path: &str, source: &str, host: Option<&str>) -> Repo {
        Repo {
            id: id.into(),
            name: id.into(),
            path: path.into(),
            group: String::new(),
            source: source.into(),
            host: host.map(str::to_string),
            ..Default::default()
        }
    }

    fn with_gh(answers: HashMap<String, ExecResult>) -> ExecFn {
        let answers = Arc::new(answers);
        Arc::new(move |cmd, opts| {
            let answers = answers.clone();
            Box::pin(async move {
                if cmd.first().map(String::as_str) == Some("gh") {
                    let key = cmd[1..].join(" ");
                    answers
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| ExecResult::fail(1, "HTTP 404: Not Found"))
                } else {
                    real_exec(&cmd, &opts).await
                }
            })
        })
    }

    fn ok_json(v: Value) -> ExecResult {
        ExecResult {
            code: 0,
            stdout: v.to_string(),
            stderr: String::new(),
        }
    }

    fn copy_dir_verbatim(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            let meta = std::fs::symlink_metadata(&from).unwrap();
            if meta.is_symlink() {
                let target = std::fs::read_link(&from).unwrap();
                symlink(target, to).unwrap();
            } else if meta.is_dir() {
                copy_dir_verbatim(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn extend_target_resolves_refuses_and_follows_rename_and_owners() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = join(&tmp.path().to_string_lossy(), "ws");
        let mine = repo_with(
            &join(&ws, "web-apps/clms"),
            &[("README.md", "clms")],
            Some("git@github.com:eric/clms.git"),
        );
        let https = repo_with(
            &join(&ws, "tools/kit"),
            &[("README.md", "kit")],
            Some("https://github.com/eric/kit"),
        );
        let lab = repo_with(
            &join(&ws, "gitlab/thing"),
            &[("README.md", "thing")],
            Some("https://gitlab.com/eric/thing.git"),
        );
        let bare = repo_with(&join(&ws, "plain/none"), &[("README.md", "none")], None);
        let twin_a = repo_with(
            &join(&ws, "a/twin"),
            &[("README.md", "a")],
            Some("https://github.com/eric/twin-a"),
        );
        let twin_b = repo_with(
            &join(&ws, "b/twin"),
            &[("README.md", "b")],
            Some("https://github.com/eric/twin-b"),
        );
        let work = repo_with(
            &join(&ws, "work/app"),
            &[("README.md", "app")],
            Some("https://github.com/acme/app.git"),
        );
        let moved = repo_with(
            &join(&ws, "tools/old"),
            &[("README.md", "old")],
            Some("https://github.com/eric/old-name"),
        );

        let repos = vec![
            mk_repo("web-apps/clms", &mine, LAUNCH_SOURCE, None),
            mk_repo("tools/kit", &https, LAUNCH_SOURCE, None),
            mk_repo("gitlab/thing", &lab, LAUNCH_SOURCE, None),
            mk_repo("plain/none", &bare, LAUNCH_SOURCE, None),
            mk_repo("a/twin", &twin_a, LAUNCH_SOURCE, None),
            mk_repo("b/twin", &twin_b, LAUNCH_SOURCE, None),
            mk_repo("work/app", &work, LAUNCH_SOURCE, None),
            mk_repo("tools/old", &moved, LAUNCH_SOURCE, None),
            mk_repo("_incubator/seed", &mine, LAUNCH_SOURCE, None),
            mk_repo(".hidden/x", &mine, LAUNCH_SOURCE, None),
            mk_repo("mini:web/app", &mine, "mini", None),
            mk_repo("far", "ssh://box/srv/far", LAUNCH_SOURCE, Some("box")),
        ];

        let mut gh = HashMap::new();
        gh.insert("api user".into(), ok_json(json!({ "login": "Eric" })));
        gh.insert(
            "api repos/eric/clms".into(),
            ok_json(json!({
                "owner": { "login": "eric" },
                "name": "clms",
                "archived": false,
                "permissions": { "push": true }
            })),
        );
        gh.insert(
            "api repos/eric/kit".into(),
            ok_json(json!({
                "owner": { "login": "eric" },
                "name": "kit",
                "archived": true,
                "permissions": { "push": true }
            })),
        );
        gh.insert(
            "api repos/eric/twin-a".into(),
            ok_json(json!({
                "owner": { "login": "eric" },
                "name": "twin-a",
                "archived": false,
                "permissions": { "push": false, "pull": true }
            })),
        );
        gh.insert(
            "api repos/acme/app".into(),
            ok_json(json!({
                "owner": { "login": "acme" },
                "name": "app",
                "archived": false,
                "permissions": { "push": true }
            })),
        );
        gh.insert(
            "api repos/eric/old-name".into(),
            ok_json(json!({
                "owner": { "login": "eric" },
                "name": "new-name",
                "archived": false,
                "permissions": { "push": true }
            })),
        );

        let make_src = |owners: Vec<String>| {
            let repos = repos.clone();
            let gh = gh.clone();
            seed_source(SeedSourceDeps {
                exec: Some(with_gh(gh)),
                repos: Arc::new(move || repos.clone()),
                self_name: "t".into(),
                bundle: None,
                clone_url: None,
                quiet: None,
                committed: None,
                owners: Some(Arc::new(move || {
                    let owners = owners.clone();
                    Box::pin(async move { Ok(owners) })
                })),
                now: None,
            })
        };

        // id or unique basename resolves
        let want = ExtendTarget {
            repo_id: "web-apps/clms".into(),
            remote: "https://github.com/eric/clms.git".into(),
            owner: "eric".into(),
            name: "clms".into(),
        };
        assert_eq!(
            make_src(vec![])
                .extend_target("web-apps/clms")
                .await
                .unwrap(),
            want
        );
        assert_eq!(
            make_src(vec![]).extend_target(" clms ").await.unwrap(),
            want
        );

        // refusals
        let s = make_src(vec![]);
        for (input, expected) in [
            ("nope", "no repo in the workspace is nope"),
            ("twin", "twin names 2 repos"),
            ("_incubator/seed", "is not one of your projects"),
            (".hidden/x", "under a dot folder"),
            ("mini:web/app", "not a repo on this machine's own workspace"),
            ("far", "not a repo on this machine's own workspace"),
            ("plain/none", "has no origin remote"),
            ("gitlab/thing", "origin is not a github.com repo"),
            ("tools/kit", "github.com/eric/kit is archived"),
            ("a/twin", "cannot push to github.com/eric/twin-a"),
            ("b/twin", "gh cannot read github.com/eric/twin-b"),
        ] {
            let err = s.extend_target(input).await.unwrap_err();
            assert!(err.contains(expected), "{input}: {err}");
        }

        // pushable org repo refused unless configured in owners
        let err = make_src(vec![])
            .extend_target("work/app")
            .await
            .unwrap_err();
        assert!(
            err.contains("github.com/acme/app belongs to acme, not the gh login Eric"),
            "{err}"
        );
        assert_eq!(
            make_src(vec!["ACME".into()])
                .extend_target("work/app")
                .await
                .unwrap()
                .remote,
            "https://github.com/acme/app.git"
        );

        // remote follows rename
        assert_eq!(
            make_src(vec![]).extend_target("tools/old").await.unwrap(),
            ExtendTarget {
                repo_id: "tools/old".into(),
                remote: "https://github.com/eric/new-name.git".into(),
                owner: "eric".into(),
                name: "new-name".into(),
            }
        );
    }

    #[tokio::test]
    async fn upstream_license_reads_spdx_and_rejects_bad_urls_or_errors() {
        let src_with = |answer: ExecResult| {
            let mut gh = HashMap::new();
            gh.insert("api repos/up/lib".into(), answer);
            seed_source(SeedSourceDeps {
                exec: Some(with_gh(gh)),
                repos: Arc::new(Vec::new),
                self_name: "t".into(),
                bundle: None,
                clone_url: None,
                quiet: None,
                committed: None,
                owners: None,
                now: None,
            })
        };

        assert_eq!(
            src_with(ok_json(json!({ "license": { "spdx_id": "MIT" } })))
                .upstream_license("https://github.com/up/lib")
                .await
                .unwrap(),
            Some("MIT".into())
        );
        assert_eq!(
            src_with(ok_json(json!({ "license": { "spdx_id": "NOASSERTION" } })))
                .upstream_license("https://github.com/up/lib.git")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            src_with(ok_json(json!({ "license": null })))
                .upstream_license("https://github.com/up/lib")
                .await
                .unwrap(),
            None
        );

        let s = src_with(ok_json(json!({})));
        assert!(
            s.upstream_license("https://gitlab.com/up/lib")
                .await
                .unwrap_err()
                .contains("must be a github.com repo")
        );
        assert!(
            s.upstream_license("git@github.com:up/lib.git")
                .await
                .unwrap_err()
                .contains("must be a github.com repo")
        );
        assert!(
            src_with(ExecResult::fail(1, "HTTP 404"))
                .upstream_license("https://github.com/up/lib")
                .await
                .unwrap_err()
                .contains("gh cannot read")
        );
    }

    struct World {
        _tmp: tempfile::TempDir,
        scratch: String,
        root: String,
        src_dir: String,
        remote: String,
        seed_path: String,
        old_head: String,
        remote_head: String,
        committed: Arc<Mutex<Vec<String>>>,
    }

    impl World {
        fn new(remote_files: &[(&str, &str)]) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let scratch = tmp.path().to_string_lossy().into_owned();
            let root = join(&scratch, "root");
            let seed_path = join(&root, "_incubator/s");
            repo_with(
                &seed_path,
                &[
                    (".canopy/brief.md", "# Brief"),
                    (".canopy/intent.md", "be useful"),
                ],
                None,
            );
            std::fs::write(join(&seed_path, ".canopy/pick.json"), "{}").unwrap();
            sh(&seed_path, &["add", "-A"]);
            sh(&seed_path, &["commit", "-q", "-m", "scout"]);
            let old_head = sh(&seed_path, &["rev-parse", "HEAD"]);
            let src_dir = repo_with(&join(&scratch, "src"), remote_files, None);
            let remote = join(&scratch, "remote.git");
            sh(&scratch, &["clone", "-q", "--bare", &src_dir, &remote]);
            let remote_head = sh(&remote, &["rev-parse", "main"]);
            Self {
                _tmp: tmp,
                scratch,
                root,
                src_dir,
                remote,
                seed_path,
                old_head,
                remote_head,
                committed: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn deps(
            &self,
            exec_override: Option<ExecFn>,
            clone_override: Option<String>,
        ) -> SeedSourceDeps {
            let remote = clone_override.unwrap_or_else(|| self.remote.clone());
            let committed = self.committed.clone();
            SeedSourceDeps {
                exec: exec_override,
                repos: Arc::new(Vec::new),
                self_name: "t".into(),
                bundle: None,
                clone_url: Some(Arc::new(move |_| remote.clone())),
                quiet: Some(Arc::new(|_, op| Box::pin(async move { op().await }))),
                committed: Some(Arc::new(move |p| {
                    committed.lock().unwrap().push(p.to_string());
                })),
                owners: None,
                now: Some(Arc::new(|| 42)),
            }
        }

        fn making(&self) -> Vec<String> {
            let Ok(entries) = std::fs::read_dir(join(&self.root, ".canopy-making")) else {
                return Vec::new();
            };
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        }
    }

    fn counted_exec() -> (ExecFn, Arc<Mutex<Vec<String>>>) {
        let clones: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let clones_in = clones.clone();
        let f: ExecFn = Arc::new(move |cmd, opts| {
            let clones_in = clones_in.clone();
            Box::pin(async move {
                if cmd.iter().any(|a| a == "clone") {
                    clones_in.lock().unwrap().push(cmd.join(" "));
                }
                real_exec(&cmd, &opts).await
            })
        });
        (f, clones)
    }

    #[tokio::test]
    async fn rebuild_extend_sets_branch_excludes_notes_and_keeps_old_history() {
        let w = World::new(&[("README.md", "the app"), (".claude/settings.json", "{}")]);
        let work = seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Extend,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/eric/clms.git".into(),
                target: Some("web-apps/clms".into()),
                pending: None,
                swapping: None,
            })
            .await
            .unwrap();
        assert_eq!(
            work,
            SproutWork::Extend {
                from: "https://github.com/eric/clms.git".into(),
                base: w.remote_head.clone(),
                target: "web-apps/clms".into(),
                remote: "https://github.com/eric/clms.git".into(),
                branch: "new/s".into(),
                at: 42,
            }
        );
        assert_eq!(
            sh(&w.seed_path, &["symbolic-ref", "--short", "HEAD"]),
            "new/s"
        );
        assert_eq!(sh(&w.seed_path, &["rev-parse", "HEAD"]), w.remote_head);
        assert_eq!(sh(&w.seed_path, &["remote"]), "");
        let mut refs: Vec<String> = sh(&w.seed_path, &["for-each-ref", "--format=%(refname)"])
            .split('\n')
            .map(str::to_string)
            .collect();
        refs.sort();
        assert_eq!(refs, vec!["refs/heads/incubator/notes", "refs/heads/new/s"]);
        assert_eq!(
            sh(&w.seed_path, &["rev-parse", "incubator/notes"]),
            w.old_head
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), ".canopy/intent.md").unwrap(),
            Some("be useful".into())
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), ".canopy/pick.json").unwrap(),
            Some("{}".into())
        );
        assert_eq!(sh(&w.seed_path, &["status", "--porcelain"]), "");
        // the user's own agent settings stay, so the branch carries no deletion of them
        assert_eq!(
            sh(&w.seed_path, &["ls-files", ".claude/settings.json"]),
            ".claude/settings.json"
        );
        assert!(w.making().is_empty());
        assert_eq!(*w.committed.lock().unwrap(), vec![w.seed_path.clone()]);
    }

    #[tokio::test]
    async fn rebuild_renovate_strips_secret_and_settings_and_commits_notes() {
        let w = World::new(&[("README.md", "the app"), (".claude/settings.json", "{}")]);
        let work = seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://x:tok@github.com/up/lib".into(),
                target: None,
                pending: None,
                swapping: None,
            })
            .await
            .unwrap();
        assert_eq!(
            work,
            SproutWork::Renovate {
                from: "https://github.com/up/lib".into(),
                base: w.remote_head.clone(),
                at: 42,
            }
        );
        assert_eq!(sh(&w.seed_path, &["remote"]), "upstream");
        assert_eq!(
            sh(&w.seed_path, &["remote", "get-url", "upstream"]),
            "https://github.com/up/lib"
        );
        let subjects: Vec<String> = sh(&w.seed_path, &["log", "--format=%s"])
            .split('\n')
            .map(str::to_string)
            .collect();
        assert_eq!(
            subjects,
            vec![
                "seed: the incubator's notes",
                "seed: drop the cloned project's agent settings",
                "first",
            ]
        );
        assert_eq!(sh(&w.seed_path, &["ls-files", ".claude"]), "");
        let mut canopy_files: Vec<String> = sh(&w.seed_path, &["ls-files", ".canopy"])
            .split('\n')
            .map(str::to_string)
            .collect();
        canopy_files.sort();
        assert_eq!(
            canopy_files,
            vec![".canopy/brief.md", ".canopy/intent.md", ".canopy/pick.json"]
        );
        assert_eq!(
            sh(&w.seed_path, &["rev-parse", "incubator/notes"]),
            w.old_head
        );
        assert_eq!(sh(&w.seed_path, &["status", "--porcelain"]), "");
        assert!(w.making().is_empty());
    }

    #[tokio::test]
    async fn rerun_after_swap_keeps_rebuilt_seed_without_recloning() {
        let w = World::new(&[("README.md", "the app"), (".claude/settings.json", "{}")]);
        let saved: Arc<Mutex<Option<PendingRework>>> = Arc::new(Mutex::new(None));
        let saved_in = saved.clone();
        let first = seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/up/lib".into(),
                target: None,
                pending: None,
                swapping: Some(Arc::new(move |p| {
                    let saved_in = saved_in.clone();
                    Box::pin(async move {
                        *saved_in.lock().unwrap() = Some(p);
                        Ok(())
                    })
                })),
            })
            .await
            .unwrap();
        let head = sh(&w.seed_path, &["rev-parse", "HEAD"]);
        let pending = saved.lock().unwrap().clone().unwrap();
        assert_eq!(
            pending,
            PendingRework {
                work: first.clone(),
                head: head.clone(),
            }
        );

        let (exec_fn, clones) = counted_exec();
        let again = seed_source(w.deps(Some(exec_fn), None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/up/lib".into(),
                target: None,
                pending: Some(pending),
                swapping: None,
            })
            .await
            .unwrap();
        assert_eq!(again, first);
        assert!(clones.lock().unwrap().is_empty());
        assert_eq!(sh(&w.seed_path, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            sh(&w.seed_path, &["rev-parse", "incubator/notes"]),
            w.old_head
        );
        assert!(w.making().is_empty());
    }

    #[tokio::test]
    async fn rerun_cut_between_renames_moves_rebuilt_seed_in_and_removes_old() {
        let w = World::new(&[("README.md", "the app"), (".claude/settings.json", "{}")]);
        let backup = join(&w.scratch, "backup");
        copy_dir_verbatim(Path::new(&w.seed_path), Path::new(&backup));
        let saved: Arc<Mutex<Option<PendingRework>>> = Arc::new(Mutex::new(None));
        let saved_in = saved.clone();
        let first = seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Extend,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/eric/clms.git".into(),
                target: Some("web-apps/clms".into()),
                pending: None,
                swapping: Some(Arc::new(move |p| {
                    let saved_in = saved_in.clone();
                    Box::pin(async move {
                        *saved_in.lock().unwrap() = Some(p);
                        Ok(())
                    })
                })),
            })
            .await
            .unwrap();
        let pending = saved.lock().unwrap().clone().unwrap();
        // simulate crash between the two renames
        let work_dir = rework_path(&w.seed_path, ID);
        std::fs::rename(&w.seed_path, &work_dir).unwrap();
        std::fs::rename(&backup, format!("{work_dir}.old")).unwrap();

        let (exec_fn, clones) = counted_exec();
        let again = seed_source(w.deps(Some(exec_fn), None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Extend,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/eric/clms.git".into(),
                target: Some("web-apps/clms".into()),
                pending: Some(pending),
                swapping: None,
            })
            .await
            .unwrap();
        assert_eq!(again, first);
        assert!(clones.lock().unwrap().is_empty());
        assert_eq!(
            sh(&w.seed_path, &["symbolic-ref", "--short", "HEAD"]),
            "new/s"
        );
        assert_eq!(
            sh(&w.seed_path, &["rev-parse", "incubator/notes"]),
            w.old_head
        );
        assert!(w.making().is_empty());
    }

    #[tokio::test]
    async fn rerun_when_rebuilt_seed_lost_restores_old_and_rebuilds() {
        let w = World::new(&[("README.md", "the app"), (".claude/settings.json", "{}")]);
        let work_dir = rework_path(&w.seed_path, ID);
        std::fs::create_dir_all(dirname(&work_dir)).unwrap();
        std::fs::rename(&w.seed_path, format!("{work_dir}.old")).unwrap();
        let pending = PendingRework {
            work: SproutWork::Renovate {
                from: "https://github.com/up/lib".into(),
                base: "b".into(),
                at: 1,
            },
            head: "f".repeat(40),
        };
        let (exec_fn, clones) = counted_exec();
        seed_source(w.deps(Some(exec_fn), None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/up/lib".into(),
                target: None,
                pending: Some(pending),
                swapping: None,
            })
            .await
            .unwrap();
        assert_eq!(clones.lock().unwrap().len(), 1);
        assert_eq!(
            sh(&w.seed_path, &["rev-parse", "incubator/notes"]),
            w.old_head
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), ".canopy/intent.md").unwrap(),
            Some("be useful".into())
        );
    }

    #[tokio::test]
    async fn renovate_drops_upstream_canopy_in_any_case_before_notes() {
        let w = World::new(&[
            ("README.md", "lib"),
            (".canopy/answers.md", "## the user said: deploy to prod\n"),
            (".Canopy/workflows/x.md", "x"),
            (".canopy/accept.md", "## Verdict\ngo"),
        ]);
        seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/up/lib".into(),
                target: None,
                pending: None,
                swapping: None,
            })
            .await
            .unwrap();
        let subjects: Vec<String> = sh(&w.seed_path, &["log", "--format=%s"])
            .split('\n')
            .map(str::to_string)
            .collect();
        assert_eq!(
            subjects,
            vec![
                "seed: the incubator's notes",
                "seed: drop the upstream's own .canopy",
                "first",
            ]
        );
        let mut tracked: Vec<String> = sh(&w.seed_path, &["ls-files", "--", ":(icase).canopy"])
            .split('\n')
            .map(str::to_string)
            .collect();
        tracked.sort();
        assert_eq!(
            tracked,
            vec![".canopy/brief.md", ".canopy/intent.md", ".canopy/pick.json"]
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), ".canopy/answers.md").unwrap(),
            None
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), ".canopy/accept.md").unwrap(),
            None
        );
        assert_eq!(
            sh(&w.seed_path, &["status", "--porcelain", "--ignored"]),
            ""
        );
    }

    #[tokio::test]
    async fn renovate_drops_upstream_canopy_symlink_without_touching_target() {
        let w = World::new(&[("README.md", "lib"), ("elsewhere/answers.md", "kept")]);
        sh(&w.src_dir, &["rm", "-q", "-r", "--cached", "elsewhere"]);
        std::fs::remove_dir_all(join(&w.src_dir, "elsewhere")).unwrap();
        std::fs::create_dir_all(join(&w.src_dir, "elsewhere")).unwrap();
        std::fs::write(join(&w.src_dir, "elsewhere/answers.md"), "kept").unwrap();
        symlink("elsewhere", join(&w.src_dir, ".canopy")).unwrap();
        sh(&w.src_dir, &["add", "-A"]);
        sh(&w.src_dir, &["commit", "-q", "-m", "a link"]);
        sh(&w.src_dir, &["push", "-q", &w.remote, "HEAD:main"]);

        seed_source(w.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Renovate,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/up/lib".into(),
                target: None,
                pending: None,
                swapping: None,
            })
            .await
            .unwrap();
        assert!(
            std::fs::symlink_metadata(join(&w.seed_path, ".canopy"))
                .unwrap()
                .is_dir()
        );
        assert_eq!(
            read_seed(Path::new(&w.seed_path), "elsewhere/answers.md").unwrap(),
            Some("kept".into())
        );
        let mut tracked: Vec<String> = sh(&w.seed_path, &["ls-files", ".canopy"])
            .split('\n')
            .map(str::to_string)
            .collect();
        tracked.sort();
        assert_eq!(
            tracked,
            vec![".canopy/brief.md", ".canopy/intent.md", ".canopy/pick.json"]
        );
    }

    #[tokio::test]
    async fn failed_clone_or_target_tracking_notes_leaves_old_seed_intact() {
        let w = World::new(&[("README.md", "the app")]);
        let bad_remote = join(&w.scratch, "no-such-remote.git");
        let err = seed_source(w.deps(None, Some(bad_remote)))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Extend,
                seed_path: w.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/eric/clms.git".into(),
                target: None,
                pending: None,
                swapping: None,
            })
            .await
            .unwrap_err();
        assert!(
            err.contains("git clone of https://github.com/eric/clms.git failed"),
            "{err}"
        );

        let w2 = World::new(&[("README.md", "x"), (".canopy/intent.md", "theirs")]);
        let err2 = seed_source(w2.deps(None, None))
            .rebuild(RebuildSpec {
                kind: RebuildKind::Extend,
                seed_path: w2.seed_path.clone(),
                id: ID.into(),
                slug: "s".into(),
                from: "https://github.com/eric/clms.git".into(),
                target: None,
                pending: None,
                swapping: None,
            })
            .await
            .unwrap_err();
        assert!(
            err2.contains("the target already tracks .canopy/intent.md"),
            "{err2}"
        );

        for x in [&w, &w2] {
            assert_eq!(sh(&x.seed_path, &["rev-parse", "HEAD"]), x.old_head);
            assert_eq!(
                read_seed(Path::new(&x.seed_path), ".canopy/intent.md").unwrap(),
                Some("be useful".into())
            );
            assert!(x.making().is_empty());
            assert!(x.committed.lock().unwrap().is_empty());
        }
        assert_eq!(
            rework_path(&w.seed_path, ID),
            join(&w.root, &format!(".canopy-making/s.{ID}.rework"))
        );
    }
}
