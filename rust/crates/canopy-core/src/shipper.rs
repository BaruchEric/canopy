//! The incubator's deploy (`src/core/shipper.ts`, spec amendment 2), carried
//! out by canopy and not by an agent: the private GitHub repo, the push, the
//! Vercel link and deploy, the Firebase side of `vercel+firebase`, extend's
//! branch review and hand-off push, and a smoke GET of the production url.
//! Every outside call (exec, HTTP fetch, which, bundle) goes through injected
//! deps so `canopy-core` stays HTTP-free and tests drive it with fakes.

use crate::clips::js_slice;
use crate::deploy::{
    DeployEnv, VercelCmd, deploy_ready, deployment_url, framework_of, is_vercel_app_url,
    production_url, repo_candidates, serves_file, smoke_refusal, strange_aliases, vercel_args,
    vercel_config_refusal, vercel_project, with_canopy_ignored,
};
use crate::exec::{ExecOptions, ExecResult, exec as real_exec, which_in};
use crate::firebase::{
    firebase_config_refusal, firebase_env, firebase_files, firebase_result, sdk_config_of,
};
pub(crate) use crate::js::encode_uri_component;
use crate::pathx::{join, js_len, js_squash_ws, js_trim};
use crate::seed::{read_seed, write_seed};
use crate::seedmirror::{Bundle, bundle_seed};
use crate::sprout::{
    NOTE_FILES, branch_push_refusal, extend_branch, github_repo, hand_off_flag, scripts_flag,
    show_path,
};
use rand::Rng as _;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use url::Url;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Redirect policy for an injected HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectMode {
    Follow,
    /// Follow redirects within the original origin for forms carrying credentials.
    SameOrigin,
    Manual,
}

/// An HTTP request issued by `Shipper` through its injected `fetch` dep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub redirect: RedirectMode,
    pub timeout_ms: u64,
}

/// An HTTP response returned by `ShipDeps::fetch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }
}

pub type ExecFn = Arc<dyn Fn(Vec<String>, ExecOptions) -> BoxFuture<ExecResult> + Send + Sync>;
pub type FetchFn =
    Arc<dyn Fn(HttpRequest) -> BoxFuture<Result<HttpResponse, String>> + Send + Sync>;
pub type WhichFn = Arc<dyn Fn(&str, Option<&str>) -> Option<String> + Send + Sync>;
pub type RemoteFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
pub type BundleFn = Arc<dyn Fn(String, String) -> BoxFuture<Result<Bundle, String>> + Send + Sync>;
pub type ClaimAskFn = Arc<dyn Fn(String) -> BoxFuture<Result<(), String>> + Send + Sync>;

/// How a ship step that makes something under a name keeps a second try from
/// making it twice (`NameClaim`).
pub struct NameClaim {
    /// the name a try before this one asked for, when its answer never reached the record
    pub asked: Option<String>,
    /// called with a name before it is asked for
    pub ask: ClaimAskFn,
}

/// Where an extend's branch goes (`BranchPush`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchPush {
    /// the target's https remote canopy recorded at the rebuild
    pub remote: String,
    /// the target's remote as canopy resolved it just now; a push goes only where the two agree
    pub want: String,
    pub slug: String,
    /// the commit the branch was made from
    pub base: String,
    /// the commit the user approved, which the bundle's HEAD must be; a review leaves it empty
    pub head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandOffCommit {
    pub sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandOffFile {
    pub path: String,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

/// `Omit<HandOffReview, "at" | "approved">` returned by `branch_review`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchReview {
    pub head: String,
    pub base: String,
    pub remote: String,
    pub branch: String,
    pub commits: Vec<HandOffCommit>,
    pub more_commits: usize,
    pub files: Vec<HandOffFile>,
    pub more_files: usize,
    pub flagged: Vec<String>,
}

/// A seed as one ship sends it (`ShipBundle`).
#[derive(Debug)]
pub struct ShipBundle {
    pub file: String,
    pub head: String,
    dir: String,
}

impl ShipBundle {
    /// Remove the scratch directory holding this bundle.
    pub async fn done(self) -> Result<(), String> {
        remove_dir_quiet(self.dir).await;
        Ok(())
    }
}

/// A bundle made once for the whole ship, or a seed path to bundle now.
pub enum ShipSource<'a> {
    Bundle(&'a ShipBundle),
    SeedPath(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipConfig {
    pub vercel_token: Option<String>,
    /// a Vercel team slug; None is the token's own account
    pub vercel_scope: Option<String>,
    pub backend: String,
    /// a `firebase login:ci` token; None deploys nothing to Firebase
    pub firebase_token: Option<String>,
    /// where a new project's Firestore lives; "nam5" unless FIREBASE_LOCATION says
    pub firebase_location: String,
    /// the PATH the firebase CLI runs with; the server's own PATH when None
    pub firebase_path: Option<String>,
}

/// `shipConfig()`: read ship configuration from environment variables.
pub fn ship_config(env: &HashMap<String, String>, backend: impl Into<String>) -> ShipConfig {
    let get = |k: &str| -> Option<String> {
        env.get(k)
            .map(|v| js_trim(v))
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    ShipConfig {
        vercel_token: get("VERCEL_TOKEN"),
        vercel_scope: get("VERCEL_SCOPE"),
        backend: backend.into(),
        firebase_token: get("FIREBASE_TOKEN"),
        firebase_location: get("FIREBASE_LOCATION").unwrap_or_else(|| "nam5".into()),
        firebase_path: get("CANOPY_FIREBASE_PATH"),
    }
}

/// `isLocationId()`: a Firestore location id as Google names them: nam5, eur3, us-central1.
pub fn is_location_id(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=40).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Injected external dependencies for `Shipper`.
#[derive(Clone)]
pub struct ShipDeps {
    pub exec: ExecFn,
    pub fetch: FetchFn,
    pub which: WhichFn,
    /// where "owner/name" is pushed; GitHub's https url unless a test says
    pub remote: Option<RemoteFn>,
    /// where an extend's checked remote is pushed; the remote itself unless a test maps it
    pub branch_remote: Option<RemoteFn>,
    /// the seed as a bundle in `file`, and its HEAD commit; `bundle_seed` unless a test says
    pub bundle: Option<BundleFn>,
}

impl ShipDeps {
    /// Default process/which deps paired with a caller-supplied HTTP client.
    pub fn with_fetch(fetch: FetchFn) -> Self {
        Self {
            exec: Arc::new(|cmd, opts| Box::pin(async move { real_exec(&cmd, &opts).await })),
            fetch,
            which: Arc::new(which_in),
            remote: None,
            branch_remote: None,
            bundle: None,
        }
    }
}

const REVIEW_COMMITS: usize = 50;
const REVIEW_FILES: usize = 200;
const REVIEW_FLAGS: usize = 100;

const NO_HOOKS: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
];

static OWNER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]+$").unwrap());
static NO_REPO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)could not resolve to a repository|not found").unwrap());
static EXISTS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)already exists|ALREADY_EXISTS").unwrap());
static BASE_SHA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{40}([0-9a-f]{24})?$").unwrap());
static NUMSTAT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+|-)\t(\d+|-)\t([\s\S]+)$").unwrap());

fn clip_line(s: &str, max: usize) -> String {
    let squashed = js_squash_ws(s);
    let one = js_trim(&squashed);
    if js_len(one) > max {
        format!("{}…", js_slice(one, max - 1))
    } else {
        one.to_string()
    }
}

struct NumstatRow {
    raw: String,
    path: String,
    added: Option<u64>,
    removed: Option<u64>,
}

/// `git diff -z --numstat --no-renames`: added, removed and the path, NUL-ended.
fn parse_numstat(out: &str) -> Vec<NumstatRow> {
    let mut files = Vec::new();
    for rec in out.split('\0') {
        let trimmed = rec.trim_start_matches('\n');
        let Some(caps) = NUMSTAT_RE.captures(trimmed) else {
            continue;
        };
        let a = caps.get(1).map_or("", |m| m.as_str());
        let r = caps.get(2).map_or("", |m| m.as_str());
        let raw = caps.get(3).map_or("", |m| m.as_str()).to_string();
        files.push(NumstatRow {
            path: show_path(&raw),
            raw,
            added: if a == "-" { None } else { a.parse().ok() },
            removed: if r == "-" { None } else { r.parse().ok() },
        });
    }
    files
}

fn tail(r: &ExecResult, secret: Option<&str>) -> String {
    let raw = if !r.stderr.is_empty() {
        &r.stderr
    } else {
        &r.stdout
    };
    let lines: Vec<&str> = js_trim(raw).split('\n').collect();
    let start = lines.len().saturating_sub(3);
    let joined = lines[start..].join(" ");
    let clipped = js_slice(&joined, 300);
    match secret {
        Some(s) if !s.is_empty() => clipped.replace(s, "***"),
        _ => clipped,
    }
}

fn all_true(json: &str, keys: &[&str]) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json) else {
        return false;
    };
    keys.iter()
        .all(|k| map.get(*k).and_then(Value::as_bool) == Some(true))
}

fn url_host(u: &Url) -> Option<String> {
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}

async fn mkdtemp(prefix: &str) -> Result<String, String> {
    let prefix = prefix.to_string();
    tokio::task::spawn_blocking(move || -> Result<String, String> {
        let base = std::env::temp_dir();
        for _ in 0..64 {
            let mut bytes = [0u8; 6];
            rand::rng().fill_bytes(&mut bytes);
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let path = base.join(format!("{prefix}{hex}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(path.to_string_lossy().into_owned()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("mkdtemp {prefix}: {e}")),
            }
        }
        Err(format!(
            "mkdtemp {prefix}: could not create scratch directory"
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn remove_dir_quiet(dir: String) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await;
}

/// The first symlink under `dir` (its `.git` aside) that leads outside it, by
/// its path in `dir`, or None.
async fn link_out(dir: String) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
        let dir_path = Path::new(&dir);
        let top = std::fs::canonicalize(dir_path).map_err(|e| e.to_string())?;
        fn walk(dir: &Path, top: &Path, rel: &str) -> Result<Option<String>, String> {
            let cur = if rel.is_empty() {
                dir.to_path_buf()
            } else {
                dir.join(rel)
            };
            let mut names: Vec<String> = Vec::new();
            for entry in std::fs::read_dir(&cur).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            for name in names {
                let r = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                if r == ".git" {
                    continue;
                }
                let full = dir.join(&r);
                let st = std::fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
                if st.file_type().is_symlink() {
                    let ok = std::fs::canonicalize(&full)
                        .ok()
                        .is_some_and(|to| to == top || to.starts_with(top));
                    if !ok {
                        return Ok(Some(r));
                    }
                } else if st.is_dir()
                    && let Some(found) = walk(dir, top, &r)?
                {
                    return Ok(Some(found));
                }
            }
            Ok(None)
        }
        walk(dir_path, &top, "")
    })
    .await
    .map_err(|e| e.to_string())?
}

enum GetOutcome {
    Ok { status: u16, body: String },
    Away(Option<String>),
}

/// The incubator's shipper (`shipper()` in `src/core/shipper.ts`).
#[derive(Clone)]
pub struct Shipper {
    cfg: ShipConfig,
    deps: ShipDeps,
}

impl Shipper {
    pub fn new(cfg: ShipConfig, deps: ShipDeps) -> Self {
        Self { cfg, deps }
    }

    fn scope_query(&self) -> String {
        match &self.cfg.vercel_scope {
            Some(s) if !s.is_empty() => format!("slug={}", encode_uri_component(s)),
            _ => String::new(),
        }
    }

    async fn api(
        &self,
        path: &str,
        method: &str,
        body: Option<String>,
    ) -> Result<HttpResponse, String> {
        let scope = self.scope_query();
        let url = if scope.is_empty() {
            format!("https://api.vercel.com{path}")
        } else {
            let sep = if path.contains('?') { '&' } else { '?' };
            format!("https://api.vercel.com{path}{sep}{scope}")
        };
        let mut headers = vec![(
            "authorization".into(),
            format!("Bearer {}", self.cfg.vercel_token.as_deref().unwrap_or("")),
        )];
        if body.is_some() {
            headers.push(("content-type".into(), "application/json".into()));
        }
        (self.deps.fetch)(HttpRequest {
            url,
            method: method.into(),
            headers,
            body,
            redirect: RedirectMode::Follow,
            timeout_ms: 30_000,
        })
        .await
    }

    fn need_token(&self) -> Result<&str, String> {
        self.cfg
            .vercel_token
            .as_deref()
            .ok_or_else(|| format!("add VERCEL_TOKEN to {}'s .env", self.cfg.backend))
    }

    /// Whether nothing was ever deployed to a Vercel project.
    async fn undeployed(&self, id: &str) -> Result<bool, String> {
        let res = self
            .api(
                &format!(
                    "/v6/deployments?projectId={}&limit=1",
                    encode_uri_component(id)
                ),
                "GET",
                None,
            )
            .await?;
        let body = if res.ok() { res.json() } else { None };
        let list = body
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|o| o.get("deployments"))
            .and_then(Value::as_array);
        let Some(list) = list else {
            return Err(format!(
                "the Vercel API answered {} for project {id}'s deployments",
                res.status
            ));
        };
        Ok(list.is_empty())
    }

    /// A GET of a deployed page. Redirects are followed by hand and only within
    /// its host, over https, at most 5 hops.
    async fn get(&self, start: &str, want_body: bool) -> Result<GetOutcome, String> {
        let parsed_start = Url::parse(start).map_err(|e| format!("invalid url {start}: {e}"))?;
        let host = url_host(&parsed_start);
        let mut at = start.to_string();
        for hop in 0.. {
            let res = (self.deps.fetch)(HttpRequest {
                url: at.clone(),
                method: "GET".into(),
                headers: Vec::new(),
                body: None,
                redirect: RedirectMode::Manual,
                timeout_ms: 30_000,
            })
            .await?;
            if (300..400).contains(&res.status) {
                // an empty location is none, as `loc ? ... : null` reads it
                let next = res
                    .header("location")
                    .filter(|loc| !loc.is_empty())
                    .and_then(|loc| Url::parse(&at).ok()?.join(loc).ok());
                let same_host = next
                    .as_ref()
                    .is_some_and(|u| u.scheme() == "https" && url_host(u) == host);
                if !same_host {
                    return Ok(GetOutcome::Away(next.as_ref().and_then(url_host)));
                }
                if hop >= 5 {
                    return Err(format!("{start} redirects in a loop"));
                }
                at = next.unwrap().to_string();
                continue;
            }
            let body = if want_body {
                js_slice(&res.body, 64 * 1024)
            } else {
                String::new()
            };
            return Ok(GetOutcome::Ok {
                status: res.status,
                body,
            });
        }
        unreachable!()
    }

    fn firebase_path(&self) -> String {
        self.cfg
            .firebase_path
            .clone()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_else(|| "/usr/bin:/bin".into())
    }

    /// One firebase CLI call, with the token in its env alone and a scratch
    /// home removed after.
    async fn firebase(
        &self,
        args: &[&str],
        cwd: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let Some(token) = self.cfg.firebase_token.as_deref() else {
            return Err(format!("add FIREBASE_TOKEN to {}'s .env", self.cfg.backend));
        };
        let path = self.firebase_path();
        let Some(bin) = (self.deps.which)("firebase", Some(&path)) else {
            return Err(format!(
                "the firebase CLI is not installed on {}",
                self.cfg.backend
            ));
        };
        let home = mkdtemp("canopy-firebase-").await?;
        let res = async {
            let mut cmd = Vec::with_capacity(args.len() + 3);
            cmd.push(bin);
            cmd.extend(args.iter().map(|s| (*s).to_string()));
            cmd.push("--non-interactive".into());
            cmd.push("--json".into());
            let r = (self.deps.exec)(
                cmd,
                ExecOptions {
                    cwd: Some(cwd.unwrap_or(&home).to_string()),
                    timeout_ms: Some(timeout_ms),
                    base: Some(vec![("PATH".into(), path)]),
                    env: vec![
                        ("HOME".into(), home.clone()),
                        ("XDG_CONFIG_HOME".into(), join(&home, ".config")),
                        ("XDG_CACHE_HOME".into(), join(&home, ".cache")),
                        ("NO_UPDATE_NOTIFIER".into(), "1".into()),
                        ("FIREBASE_TOKEN".into(), token.to_string()),
                    ],
                    ..Default::default()
                },
            )
            .await;
            let parsed = firebase_result(&r.stdout);
            if r.code != 0 || parsed.is_err() {
                let why = match parsed {
                    Ok(_) => tail(&r, Some(token)),
                    Err(e) => e.replace(token, "***"),
                };
                let detail = if why.is_empty() {
                    tail(&r, Some(token))
                } else {
                    why
                };
                return Err(format!(
                    "firebase {}: {detail}",
                    args.first().copied().unwrap_or("")
                ));
            }
            parsed
        }
        .await;
        remove_dir_quiet(home).await;
        res
    }

    async fn web_apps(&self, project: &str) -> Result<Vec<(String, String)>, String> {
        let listed = self
            .firebase(&["apps:list", "WEB", "--project", project], None, 120_000)
            .await?;
        let Some(arr) = listed.as_array() else {
            return Ok(Vec::new());
        };
        Ok(arr
            .iter()
            .filter_map(|a| {
                let obj = a.as_object()?;
                let app_id = obj.get("appId")?.as_str()?.to_string();
                let display = obj
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Some((app_id, display))
            })
            .collect())
    }

    /// `ready()`: None when the host can be deployed to from here, else the park reason.
    pub fn ready(&self, host: &str) -> Option<String> {
        let why = deploy_ready(
            host,
            &DeployEnv {
                vercel_token: self.cfg.vercel_token.is_some(),
                vercel_cli: (self.deps.which)("vercel", None).is_some(),
                firebase_token: self.cfg.firebase_token.is_some(),
                firebase_cli: (self.deps.which)("firebase", Some(&self.firebase_path())).is_some(),
                backend: self.cfg.backend.clone(),
            },
        );
        if why.is_some() || host != "vercel+firebase" {
            return why;
        }
        if is_location_id(&self.cfg.firebase_location) {
            None
        } else {
            Some(format!(
                "FIREBASE_LOCATION {} on {} is not a Firestore location id",
                self.cfg.firebase_location, self.cfg.backend
            ))
        }
    }

    /// `firebaseProject()`: make the Firebase project `id` under FIREBASE_TOKEN's account.
    pub async fn firebase_project(&self, id: &str) -> Result<(), String> {
        match self
            .firebase(
                &["projects:create", id, "--display-name", id],
                None,
                300_000,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                // made on an earlier try that a restart cut short: taken only when this login reaches it
                if !EXISTS_RE.is_match(&err) {
                    return Err(err);
                }
                self.web_apps(id).await.map_err(|_| err)?;
                Ok(())
            }
        }
    }

    /// `firebaseDatabase()`: make the project's default Firestore database at FIREBASE_LOCATION.
    pub async fn firebase_database(&self, project: &str) -> Result<(), String> {
        match self
            .firebase(
                &[
                    "firestore:databases:create",
                    "(default)",
                    "--location",
                    &self.cfg.firebase_location,
                    "--project",
                    project,
                ],
                None,
                300_000,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if EXISTS_RE.is_match(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// `firebaseApp()`: reuse the project's web app named `name`, or create it; returns its appId.
    pub async fn firebase_app(&self, project: &str, name: &str) -> Result<String, String> {
        if let Some((app_id, _)) = self
            .web_apps(project)
            .await?
            .into_iter()
            .find(|(_, display)| display == name)
        {
            return Ok(app_id);
        }
        let made = self
            .firebase(
                &["apps:create", "WEB", name, "--project", project],
                None,
                120_000,
            )
            .await?;
        let app_id = made
            .as_object()
            .and_then(|o| o.get("appId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let Some(app_id) = app_id else {
            return Err("firebase apps:create named no app id".into());
        };
        Ok(app_id.to_string())
    }

    /// `firebaseEnv()`: set the web app's config on the Vercel project as public env.
    pub async fn firebase_env(
        &self,
        project: &str,
        app: &str,
        vercel_project: &str,
    ) -> Result<(), String> {
        self.need_token()?;
        let sdk = self
            .firebase(
                &["apps:sdkconfig", "WEB", app, "--project", project],
                None,
                120_000,
            )
            .await?;
        let config = sdk_config_of(&sdk);
        if !config.is_some_and(|c| c.get("projectId").and_then(Value::as_str) == Some(project)) {
            return Err(format!(
                "firebase apps:sdkconfig did not answer the config of a web app in {project}"
            ));
        }
        let env = firebase_env(config.unwrap());
        let body: Vec<Value> = env
            .into_iter()
            .map(|(key, value)| {
                json!({
                    "key": key,
                    "value": value,
                    "type": "plain",
                    "target": ["production", "preview", "development"],
                })
            })
            .collect();
        let res = self
            .api(
                &format!(
                    "/v10/projects/{}/env?upsert=true",
                    encode_uri_component(vercel_project)
                ),
                "POST",
                Some(Value::Array(body).to_string()),
            )
            .await?;
        if !res.ok() {
            return Err(format!(
                "the Vercel API answered {} setting the Firebase config on project {vercel_project}",
                res.status
            ));
        }
        let answer = res.json();
        let failed = answer
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|o| o.get("failed"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if failed > 0 {
            return Err(format!(
                "the Vercel API refused {failed} of the Firebase config's env on project {vercel_project}"
            ));
        }
        Ok(())
    }

    /// `firebaseDeploy()`: deploy firebase.json's Firestore rules and indexes
    /// from a fresh clone of the bundle.
    pub async fn firebase_deploy(&self, from: ShipSource<'_>, project: &str) -> Result<(), String> {
        let owned = match from {
            ShipSource::Bundle(_) => None,
            ShipSource::SeedPath(p) => Some(self.bundle(p).await?),
        };
        let b = match from {
            ShipSource::Bundle(b) => b,
            ShipSource::SeedPath(_) => owned.as_ref().unwrap(),
        };
        let res = self.firebase_deploy_from(&b.file, &b.head, project).await;
        if let Some(made) = owned {
            let _ = made.done().await;
        }
        res
    }

    async fn firebase_deploy_from(
        &self,
        file: &str,
        head: &str,
        project: &str,
    ) -> Result<(), String> {
        let tmp = mkdtemp("canopy-firebase-deploy-").await?;
        let res = async {
            let app = join(&tmp, "app");
            let opts = |cwd: String| ExecOptions {
                cwd: Some(cwd),
                timeout_ms: Some(300_000),
                env: vec![
                    ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                    ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
                ],
                ..Default::default()
            };
            let cloned = (self.deps.exec)(
                git_cmd(&["clone", "--no-checkout", "--quiet", "--", file, &app]),
                opts(tmp.clone()),
            )
            .await;
            if cloned.code != 0 {
                return Err(format!(
                    "git clone of the seed's bundle: {}",
                    tail(&cloned, None)
                ));
            }
            let checked = (self.deps.exec)(
                git_cmd(&["checkout", "-q", "--detach", head]),
                opts(app.clone()),
            )
            .await;
            if checked.code != 0 {
                return Err(format!(
                    "git checkout of the seed's HEAD: {}",
                    tail(&checked, None)
                ));
            }
            // strip .firebaserc and any .env* file from the fresh clone
            let app_clean = app.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                for entry in std::fs::read_dir(&app_clean).map_err(|e| e.to_string())? {
                    let entry = entry.map_err(|e| e.to_string())?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name == ".firebaserc" || name.starts_with(".env") {
                        let p = entry.path();
                        if p.is_dir() && !p.is_symlink() {
                            let _ = std::fs::remove_dir_all(&p);
                        } else {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;

            let config = {
                let app_p = app.clone();
                tokio::task::spawn_blocking(move || read_seed(Path::new(&app_p), "firebase.json"))
                    .await
                    .map_err(|e| e.to_string())??
            };
            if let Some(refused) = firebase_config_refusal(config.as_deref()) {
                return Err(refused);
            }
            for f in firebase_files(config.as_deref().unwrap_or("")) {
                let app_p = app.clone();
                let f_c = f.clone();
                let found =
                    tokio::task::spawn_blocking(move || read_seed(Path::new(&app_p), &f_c))
                        .await
                        .map_err(|e| e.to_string())??;
                if found.is_none() {
                    return Err(format!("firebase.json names {f}, which is not in the repo"));
                }
            }
            if let Some(out) = link_out(app.clone()).await? {
                return Err(format!(
                    "{out} is a symlink out of the repo, so canopy will not hand the repo to the firebase CLI"
                ));
            }
            self.firebase(
                &["deploy", "--only", "firestore", "--project", project],
                Some(&app),
                600_000,
            )
            .await?;
            Ok(())
        }
        .await;
        remove_dir_quiet(tmp).await;
        res
    }

    /// `createRepo()`: create a new private repo under the gh login, "owner/name".
    pub async fn create_repo(
        &self,
        slug: &str,
        description: &str,
        claim: Option<&NameClaim>,
    ) -> Result<String, String> {
        let who = (self.deps.exec)(
            sv(&["gh", "api", "user", "--jq", ".login"]),
            ExecOptions {
                timeout_ms: Some(30_000),
                ..Default::default()
            },
        )
        .await;
        let owner = js_trim(&who.stdout).to_string();
        if who.code != 0 || !OWNER_RE.is_match(&owner) {
            return Err(format!(
                "gh cannot say who it is logged in as: {}",
                tail(&who, None)
            ));
        }
        let names: Vec<String> = repo_candidates(slug)
            .into_iter()
            .map(|name| format!("{owner}/{name}"))
            .collect();
        if let Some(asked) = claim.and_then(|c| c.asked.as_deref())
            && names.iter().any(|n| n == asked)
        {
            let seen = (self.deps.exec)(
                sv(&["gh", "repo", "view", asked, "--json", "isPrivate,isEmpty"]),
                ExecOptions {
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await;
            if seen.code == 0 {
                if all_true(&seen.stdout, &["isPrivate", "isEmpty"]) {
                    return Ok(asked.to_string());
                }
            } else {
                let err_text = if !seen.stderr.is_empty() {
                    &seen.stderr
                } else {
                    &seen.stdout
                };
                if !NO_REPO_RE.is_match(err_text) {
                    return Err(format!("gh repo view {asked}: {}", tail(&seen, None)));
                }
            }
        }
        for full in names {
            let seen = (self.deps.exec)(
                sv(&["gh", "repo", "view", &full, "--json", "name"]),
                ExecOptions {
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await;
            if seen.code == 0 {
                continue;
            }
            if let Some(c) = claim {
                (c.ask)(full.clone()).await?;
            }
            let desc = js_slice(description, 300);
            let made = (self.deps.exec)(
                sv(&[
                    "gh",
                    "repo",
                    "create",
                    &full,
                    "--private",
                    "--disable-wiki",
                    "--description",
                    &desc,
                ]),
                ExecOptions {
                    timeout_ms: Some(60_000),
                    ..Default::default()
                },
            )
            .await;
            if made.code != 0 {
                return Err(format!("gh repo create {full}: {}", tail(&made, None)));
            }
            return Ok(full);
        }
        Err(format!(
            "every name from {slug} to {slug}-9 is taken on GitHub"
        ))
    }

    /// `project()`: make a Vercel project under a free candidate name with the
    /// seed's detected framework.
    pub async fn project(
        &self,
        slug: &str,
        seed_path: &str,
        claim: Option<&NameClaim>,
    ) -> Result<String, String> {
        self.need_token()?;
        let pkg = {
            let seed_path = seed_path.to_string();
            tokio::task::spawn_blocking(move || {
                read_seed(Path::new(&seed_path), "package.json")
                    .ok()
                    .flatten()
            })
            .await
            .ok()
            .flatten()
        };
        let framework = framework_of(pkg.as_deref());
        let names: Vec<String> = repo_candidates(slug)
            .into_iter()
            .map(|n| vercel_project(&n))
            .collect();
        if let Some(asked) = claim.and_then(|c| c.asked.as_deref())
            && names.iter().any(|n| n == asked)
        {
            let res = self
                .api(
                    &format!("/v9/projects/{}", encode_uri_component(asked)),
                    "GET",
                    None,
                )
                .await?;
            if res.ok() {
                let id = res
                    .json()
                    .and_then(|v| v.get("id").and_then(Value::as_str).map(String::from))
                    .filter(|s| !s.is_empty());
                if let Some(id) = id
                    && self.undeployed(&id).await?
                {
                    return Ok(asked.to_string());
                }
            } else if res.status != 404 {
                return Err(format!(
                    "the Vercel API answered {} for project {asked}",
                    res.status
                ));
            }
        }
        for name in names {
            let res = self
                .api(
                    &format!("/v9/projects/{}", encode_uri_component(&name)),
                    "GET",
                    None,
                )
                .await?;
            if res.ok() {
                continue;
            }
            if res.status != 404 {
                return Err(format!(
                    "the Vercel API answered {} for project {name}",
                    res.status
                ));
            }
            if let Some(c) = claim {
                (c.ask)(name.clone()).await?;
            }
            let body = match framework {
                Some(fw) => json!({ "name": name, "framework": fw }),
                None => json!({ "name": name }),
            };
            let made = self
                .api("/v11/projects", "POST", Some(body.to_string()))
                .await?;
            if made.ok() {
                return Ok(name);
            }
            if made.status == 409 {
                continue;
            }
            return Err(format!(
                "the Vercel API answered {} making project {name}",
                made.status
            ));
        }
        Err(format!(
            "every Vercel project name from {slug} to {slug}-9 is taken"
        ))
    }

    /// `bundle()`: make a bundle of the seed in a scratch folder canopy owns.
    pub async fn bundle(&self, seed_path: &str) -> Result<ShipBundle, String> {
        let tmp = mkdtemp("canopy-bundle-").await?;
        let file = join(&tmp, "seed.bundle");
        let res = match &self.deps.bundle {
            Some(f) => f(seed_path.to_string(), file.clone()).await,
            None => bundle_seed(seed_path, &file, 300_000).await,
        };
        match res {
            Ok(b) => Ok(ShipBundle {
                file,
                head: b.head,
                dir: tmp,
            }),
            Err(err) => {
                remove_dir_quiet(tmp).await;
                Err(err)
            }
        }
    }

    /// `push()`: push the bundle's HEAD to main from a fresh bare clone, hooks off.
    pub async fn push(&self, from: ShipSource<'_>, repo: &str) -> Result<(), String> {
        let url = match &self.deps.remote {
            Some(f) => f(repo),
            None => format!("https://github.com/{repo}.git"),
        };
        let owned = match from {
            ShipSource::Bundle(_) => None,
            ShipSource::SeedPath(p) => Some(self.bundle(p).await?),
        };
        let b = match from {
            ShipSource::Bundle(b) => b,
            ShipSource::SeedPath(_) => owned.as_ref().unwrap(),
        };
        let res = async {
            let tmp = mkdtemp("canopy-ship-").await?;
            let bare = join(&tmp, "seed.git");
            let inner = async {
                let git = |args: &[&str], cwd: &str, timeout_ms: u64| {
                    (self.deps.exec)(
                        git_cmd(args),
                        ExecOptions {
                            cwd: Some(cwd.to_string()),
                            timeout_ms: Some(timeout_ms),
                            env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
                            ..Default::default()
                        },
                    )
                };
                let cloned = git(
                    &["clone", "--bare", "--quiet", "--", &b.file, &bare],
                    &tmp,
                    300_000,
                )
                .await;
                if cloned.code != 0 {
                    return Err(format!(
                        "git clone of the seed's bundle: {}",
                        tail(&cloned, None)
                    ));
                }
                let set = git(&["remote", "set-url", "origin", &url], &bare, 30_000).await;
                if set.code != 0 {
                    return Err(format!("git remote: {}", tail(&set, None)));
                }
                let refspec = format!("{}:refs/heads/main", b.head);
                let pushed = git(&["push", "origin", &refspec], &bare, 300_000).await;
                if pushed.code != 0 {
                    return Err(format!("git push: {}", tail(&pushed, None)));
                }
                Ok(())
            }
            .await;
            remove_dir_quiet(tmp).await;
            inner
        }
        .await;
        if let Some(made) = owned {
            let _ = made.done().await;
        }
        res
    }

    async fn in_branch<T, F, Fut>(
        &self,
        from: ShipSource<'_>,
        to: &BranchPush,
        f: F,
    ) -> Result<T, String>
    where
        F: FnOnce(String, String) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let branch = extend_branch(&to.slug);
        let ref_name = format!("refs/heads/{branch}");
        if let Some(refused) = branch_push_refusal(&to.remote, &ref_name, &to.want, &to.slug) {
            return Err(refused);
        }
        if !BASE_SHA_RE.is_match(&to.base) {
            return Err("the branch's base is not a commit id".into());
        }
        let owned = match from {
            ShipSource::Bundle(_) => None,
            ShipSource::SeedPath(p) => Some(self.bundle(p).await?),
        };
        let b = match from {
            ShipSource::Bundle(b) => b,
            ShipSource::SeedPath(_) => owned.as_ref().unwrap(),
        };
        let res = async {
            let tmp = mkdtemp("canopy-handoff-").await?;
            let bare = join(&tmp, "seed.git");
            let inner = async {
                let git = |args: Vec<String>, cwd: &str, timeout_ms: u64| {
                    let mut cmd = Vec::with_capacity(1 + NO_HOOKS.len() + args.len());
                    cmd.push("git".into());
                    cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
                    cmd.extend(args);
                    (self.deps.exec)(
                        cmd,
                        ExecOptions {
                            cwd: Some(cwd.to_string()),
                            timeout_ms: Some(timeout_ms),
                            env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
                            ..Default::default()
                        },
                    )
                };
                let cloned = git(
                    sv(&["clone", "--bare", "--quiet", "--", &b.file, &bare]),
                    &tmp,
                    300_000,
                )
                .await;
                if cloned.code != 0 {
                    return Err(format!(
                        "git clone of the seed's bundle: {}",
                        tail(&cloned, None)
                    ));
                }
                let tip = git(
                    sv(&["rev-parse", "--verify", "-q", &format!("{ref_name}^{{commit}}")]),
                    &bare,
                    30_000,
                )
                .await;
                if tip.code != 0 || js_trim(&tip.stdout) != b.head {
                    return Err(format!(
                        "the seed's HEAD is not the tip of {branch}, so canopy will not push it"
                    ));
                }
                let grows = git(
                    sv(&["merge-base", "--is-ancestor", &to.base, &b.head]),
                    &bare,
                    30_000,
                )
                .await;
                if grows.code != 0 {
                    return Err(format!(
                        "{branch} does not grow from {}, the target's branch canopy cloned",
                        &to.base[..to.base.len().min(12)]
                    ));
                }
                let range = format!("{}..{}", to.base, b.head);
                let mut note_args = sv(&[
                    "log",
                    "--full-history",
                    "--no-merges",
                    "--format=",
                    "--name-only",
                    &range,
                    "--",
                ]);
                note_args.extend(NOTE_FILES.iter().map(|n| format!(":(literal){n}")));
                let touched = git(note_args, &bare, 30_000).await;
                if touched.code != 0 {
                    return Err(format!("git log of the branch: {}", tail(&touched, None)));
                }
                let mut seen_notes = HashSet::new();
                let mut notes = Vec::new();
                for line in touched.stdout.split('\n') {
                    if !js_trim(line).is_empty() && seen_notes.insert(line.to_string()) {
                        notes.push(line.to_string());
                    }
                }
                if !notes.is_empty() {
                    return Err(format!(
                        "the branch's commits touch canopy's notes ({}), which never go to the user's repo",
                        notes.join(", ")
                    ));
                }
                let merges = git(
                    sv(&["rev-list", "--min-parents=2", &range]),
                    &bare,
                    30_000,
                )
                .await;
                if merges.code != 0 {
                    return Err(format!(
                        "git rev-list of the branch: {}",
                        tail(&merges, None)
                    ));
                }
                let merge = js_trim(&merges.stdout).split('\n').next().unwrap_or("");
                if !merge.is_empty() {
                    return Err(format!(
                        "{branch} holds a merge ({}); canopy hands off a straight line of commits only",
                        &merge[..merge.len().min(12)]
                    ));
                }
                f(bare.clone(), b.head.clone()).await
            }
            .await;
            remove_dir_quiet(tmp).await;
            inner
        }
        .await;
        if let Some(made) = owned {
            let _ = made.done().await;
        }
        res
    }

    async fn git_in(&self, args: &[&str], cwd: &str, timeout_ms: u64) -> ExecResult {
        (self.deps.exec)(
            git_cmd(args),
            ExecOptions {
                cwd: Some(cwd.to_string()),
                timeout_ms: Some(timeout_ms),
                env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
                ..Default::default()
            },
        )
        .await
    }

    /// `branchReview()`: what `pushBranch` would push, after the same checks,
    /// for the user to say yes to.
    pub async fn branch_review(
        &self,
        from: ShipSource<'_>,
        to: &BranchPush,
    ) -> Result<BranchReview, String> {
        self.in_branch(from, to, |bare, head| async move {
            let range = format!("{}..{head}", to.base);
            let listed = self
                .git_in(
                    &["log", "--no-merges", "-z", "--format=%H%x1f%s", &range],
                    &bare,
                    30_000,
                )
                .await;
            if listed.code != 0 {
                return Err(format!("git log of the branch: {}", tail(&listed, None)));
            }
            let all: Vec<&str> = listed
                .stdout
                .split('\0')
                .filter(|l| !js_trim(l).is_empty())
                .collect();
            let commits: Vec<HandOffCommit> = all
                .iter()
                .take(REVIEW_COMMITS)
                .map(|l| {
                    let trimmed = js_trim(l);
                    let mut parts = trimmed.split('\x1f');
                    let sha = parts.next().unwrap_or("").to_string();
                    let subject = clip_line(parts.next().unwrap_or(""), 120);
                    HandOffCommit { sha, subject }
                })
                .collect();
            let stat = self
                .git_in(
                    &["diff", "-z", "--numstat", "--no-renames", &to.base, &head],
                    &bare,
                    30_000,
                )
                .await;
            if stat.code != 0 {
                return Err(format!("git diff of the branch: {}", tail(&stat, None)));
            }
            let files = parse_numstat(&stat.stdout);
            let touched = self
                .git_in(
                    &[
                        "log",
                        "--no-merges",
                        "-z",
                        "--format=",
                        "--name-only",
                        "--no-renames",
                        &range,
                    ],
                    &bare,
                    30_000,
                )
                .await;
            if touched.code != 0 {
                return Err(format!("git log of the branch: {}", tail(&touched, None)));
            }
            let mut seen_paths = HashSet::new();
            let mut paths = Vec::new();
            for raw in touched
                .stdout
                .split('\0')
                .chain(files.iter().map(|f| f.raw.as_str()))
            {
                let clean = raw.trim_start_matches('\n');
                if !clean.is_empty() && seen_paths.insert(clean.to_string()) {
                    paths.push(clean.to_string());
                }
            }
            let mut flagged = Vec::new();
            for path in paths {
                if let Some(why) = hand_off_flag(&path) {
                    flagged.push(format!("{}: {why}", show_path(&path)));
                }
                if path
                    .rsplit('/')
                    .next()
                    .is_some_and(|base| base.eq_ignore_ascii_case("package.json"))
                {
                    let before = {
                        let spec = format!("{}:{path}", to.base);
                        let r = self
                            .git_in(&["cat-file", "blob", &spec], &bare, 30_000)
                            .await;
                        (r.code == 0).then_some(r.stdout)
                    };
                    let after = {
                        let spec = format!("{head}:{path}");
                        let r = self
                            .git_in(&["cat-file", "blob", &spec], &bare, 30_000)
                            .await;
                        (r.code == 0).then_some(r.stdout)
                    };
                    if let Some(scripts) = scripts_flag(before.as_deref(), after.as_deref()) {
                        flagged.push(format!("{}: {scripts}", show_path(&path)));
                    }
                }
            }
            let more_commits = all.len().saturating_sub(commits.len());
            let more_files = files.len().saturating_sub(REVIEW_FILES);
            let out_files: Vec<HandOffFile> = files
                .into_iter()
                .take(REVIEW_FILES)
                .map(|f| HandOffFile {
                    path: f.path,
                    added: f.added,
                    removed: f.removed,
                })
                .collect();
            flagged.truncate(REVIEW_FLAGS);
            Ok(BranchReview {
                head,
                base: to.base.clone(),
                remote: to.want.clone(),
                branch: extend_branch(&to.slug),
                commits,
                more_commits,
                files: out_files,
                more_files,
                flagged,
            })
        })
        .await
    }

    /// `pushBranch()`: push an extend's approved branch to `new/<slug>` on its
    /// github.com remote, never forced; returns the branch's GitHub url.
    pub async fn push_branch(
        &self,
        from: ShipSource<'_>,
        to: &BranchPush,
    ) -> Result<String, String> {
        let Some(gh) = github_repo(&to.remote) else {
            return Err(format!("{} is not a github.com repo", to.remote));
        };
        let url = match &self.deps.branch_remote {
            Some(f) => f(&to.remote),
            None => to.remote.clone(),
        };
        let branch = extend_branch(&to.slug);
        let url_c = url.clone();
        let branch_c = branch.clone();
        self.in_branch(from, to, |bare, head| async move {
            if head != to.head {
                return Err(format!(
                    "the seed's HEAD is {}, not {}, the commit the hand-off was approved for",
                    &head[..head.len().min(12)],
                    &to.head[..to.head.len().min(12)]
                ));
            }
            let refspec = format!("{head}:refs/heads/{branch_c}");
            let pushed = self
                .git_in(
                    &[
                        "-c",
                        "push.followTags=false",
                        "-c",
                        "push.recurseSubmodules=no",
                        "push",
                        "--quiet",
                        "--no-verify",
                        "--",
                        &url_c,
                        &refspec,
                    ],
                    &bare,
                    300_000,
                )
                .await;
            if pushed.code != 0 {
                return Err(format!("git push: {}", tail(&pushed, None)));
            }
            Ok(())
        })
        .await?;
        Ok(format!(
            "https://github.com/{}/{}/tree/{branch}",
            gh.owner, gh.name
        ))
    }

    /// `deploy()`: deploy the bundle's HEAD to production on Vercel, smoke-check
    /// the production url and verify `.canopy/` is not served publicly.
    pub async fn deploy(&self, from: ShipSource<'_>, project: &str) -> Result<String, String> {
        let token = self.need_token()?.to_string();
        let owned = match from {
            ShipSource::Bundle(_) => None,
            ShipSource::SeedPath(p) => Some(self.bundle(p).await?),
        };
        let b = match from {
            ShipSource::Bundle(b) => b,
            ShipSource::SeedPath(_) => owned.as_ref().unwrap(),
        };
        let res = async {
            let tmp = mkdtemp("canopy-deploy-").await?;
            let inner = self
                .deploy_from(&b.file, &b.head, &tmp, project, &token)
                .await;
            remove_dir_quiet(tmp).await;
            inner
        }
        .await;
        if let Some(made) = owned {
            let _ = made.done().await;
        }
        res
    }

    async fn deploy_from(
        &self,
        file: &str,
        head: &str,
        tmp: &str,
        project: &str,
        token: &str,
    ) -> Result<String, String> {
        let found = self
            .api(
                &format!("/v9/projects/{}", encode_uri_component(project)),
                "GET",
                None,
            )
            .await?;
        if !found.ok() {
            return Err(format!(
                "the Vercel API answered {} for project {project}",
                found.status
            ));
        }
        let meta = found.json();
        let meta_obj = meta.as_ref().and_then(Value::as_object);
        let project_id = meta_obj
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let org_id = meta_obj
            .and_then(|o| o.get("accountId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if project_id.is_empty() || org_id.is_empty() {
            return Err(format!(
                "the Vercel API did not say which project and team {project} is, so canopy will not deploy it blind"
            ));
        }
        if let Some(sso) = meta_obj
            .and_then(|o| o.get("ssoProtection"))
            .and_then(Value::as_object)
            && sso.get("deploymentType").and_then(Value::as_str) != Some("preview")
        {
            let set = self
                .api(
                    &format!("/v9/projects/{}", encode_uri_component(project_id)),
                    "PATCH",
                    Some(json!({ "ssoProtection": { "deploymentType": "preview" } }).to_string()),
                )
                .await?;
            if !set.ok() {
                return Err(format!(
                    "the Vercel API answered {} setting Vercel Authentication on project {project}, so canopy will not deploy a project whose production would sit behind Vercel's login",
                    set.status
                ));
            }
        }
        let app = join(tmp, "app");
        let git_opts = |cwd: String| ExecOptions {
            cwd: Some(cwd),
            timeout_ms: Some(300_000),
            env: vec![
                ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
            ],
            ..Default::default()
        };
        let cloned = (self.deps.exec)(
            git_cmd(&["clone", "--no-checkout", "--quiet", "--", file, &app]),
            git_opts(tmp.to_string()),
        )
        .await;
        if cloned.code != 0 {
            return Err(format!(
                "git clone of the seed's bundle: {}",
                tail(&cloned, None)
            ));
        }
        let checked = (self.deps.exec)(
            git_cmd(&["checkout", "-q", "--detach", head]),
            git_opts(app.clone()),
        )
        .await;
        if checked.code != 0 {
            return Err(format!(
                "git checkout of the seed's HEAD: {}",
                tail(&checked, None)
            ));
        }
        let app_c = app.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let dot_vercel = Path::new(&app_c).join(".vercel");
            if dot_vercel.is_dir() && !dot_vercel.is_symlink() {
                let _ = std::fs::remove_dir_all(&dot_vercel);
            } else {
                let _ = std::fs::remove_file(&dot_vercel);
            }
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&app_c).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            let vercel_json = read_seed(Path::new(&app_c), "vercel.json")?;
            if let Some(refused) = vercel_config_refusal(&names, vercel_json.as_deref()) {
                return Err(refused);
            }
            let existing_ignore = read_seed(Path::new(&app_c), ".vercelignore")?;
            write_seed(
                Path::new(&app_c),
                ".vercelignore",
                &with_canopy_ignored(existing_ignore.as_deref()),
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;

        let vercel_env = vec![
            ("VERCEL_TOKEN".into(), token.to_string()),
            ("VERCEL_TELEMETRY_DISABLED".into(), "1".into()),
            ("VERCEL_ORG_ID".into(), org_id.to_string()),
            ("VERCEL_PROJECT_ID".into(), project_id.to_string()),
        ];
        let link = (self.deps.exec)(
            vercel_args(VercelCmd::Link, project, self.cfg.vercel_scope.as_deref()),
            ExecOptions {
                cwd: Some(app.clone()),
                timeout_ms: Some(120_000),
                env: vercel_env.clone(),
                ..Default::default()
            },
        )
        .await;
        if link.code != 0 {
            return Err(format!("vercel link: {}", tail(&link, Some(token))));
        }
        let out = (self.deps.exec)(
            vercel_args(VercelCmd::Deploy, project, self.cfg.vercel_scope.as_deref()),
            ExecOptions {
                cwd: Some(app.clone()),
                timeout_ms: Some(15 * 60_000),
                env: vercel_env,
                ..Default::default()
            },
        )
        .await;
        if out.code != 0 {
            return Err(format!("vercel deploy: {}", tail(&out, Some(token))));
        }
        let Some(dep) = deployment_url(&out.stdout) else {
            return Err("vercel deploy printed no deployment url".into());
        };
        let dep_host = Url::parse(&dep)
            .ok()
            .and_then(|u| url_host(&u))
            .ok_or_else(|| format!("invalid deployment url: {dep}"))?;
        let res = self
            .api(&format!("/v13/deployments/{dep_host}"), "GET", None)
            .await?;
        if !res.ok() {
            return Err(format!(
                "the Vercel API answered {} for the deployment, so canopy cannot check where it went live",
                res.status
            ));
        }
        let aliases: Vec<String> = res
            .json()
            .and_then(|v| {
                v.get("alias").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
            })
            .unwrap_or_default();
        let strange = strange_aliases(&aliases);
        if !strange.is_empty() {
            return Err(format!(
                "the deploy is also at {}, which is not a vercel.app address: remove it from the project's domains, then resume",
                strange.join(", ")
            ));
        }
        let url = production_url(&aliases, &dep);
        if !is_vercel_app_url(&url) {
            return Err(format!(
                "the deploy answered {url}, which is not a vercel.app address"
            ));
        }
        match self.get(&url, false).await? {
            GetOutcome::Away(away) => {
                return Err(format!(
                    "{url} sends visitors on to {}, likely a sign-in page: turn off deployment protection for production, then resume",
                    away.as_deref().unwrap_or("an address it does not name")
                ));
            }
            GetOutcome::Ok { status, .. } => {
                if let Some(why) = smoke_refusal(status, &url) {
                    return Err(why);
                }
            }
        }
        let intent = {
            let app_c = app.clone();
            tokio::task::spawn_blocking(move || {
                read_seed(Path::new(&app_c), ".canopy/intent.md")
                    .ok()
                    .flatten()
            })
            .await
            .ok()
            .flatten()
        };
        let note = self.get(&format!("{url}/.canopy/intent.md"), true).await?;
        if let (Some(intent), GetOutcome::Ok { status, body }) = (intent, note)
            && !intent.is_empty()
            && (200..300).contains(&status)
            && serves_file(&body, &intent)
        {
            return Err("the deploy serves the repo root; .canopy/ is public".into());
        }
        Ok(url)
    }
}

fn sv(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| (*s).to_string()).collect()
}

fn git_cmd(args: &[&str]) -> Vec<String> {
    let mut cmd = Vec::with_capacity(1 + NO_HOOKS.len() + args.len());
    cmd.push("git".into());
    cmd.extend(NO_HOOKS.iter().map(|s| (*s).to_string()));
    cmd.extend(args.iter().map(|s| (*s).to_string()));
    cmd
}

#[cfg(test)]
mod tests;
