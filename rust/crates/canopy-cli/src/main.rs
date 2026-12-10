//! `canopy-rs`, the Rust port of the `canopy` CLI (`src/cli/index.ts`).
//!
//! It answers `canopy [dir]`, `canopy tree`, `canopy status`, `canopy
//! version`, `canopy commit`, `canopy push` and `canopy pull` itself, the
//! backend verbs `note`, `awake`, `issues`, `pr`, `prs`, `scenarios`,
//! `sweep`, `kit`, `loadouts`, `groups`, `work`, `land`, `queue`,
//! `collisions`, `floorplan`, `archify`, `diagnosis`, `understand`,
//! `capacity`, `costs`, `plugins`, `people`, `clip`, `clips`, `worktrees`,
//! `workflow`, `health`, `run`, `runs`, `auth`, `coordinator`, `secrets`,
//! `new`, `incubator`, `ranger` and `mcp` (an MCP server on stdio) over
//! HTTP, `peers` (its passes on this machine's clones, the backend asked
//! for the root, and the gate a peer's ssh key runs), `tenant` on this
//! host, `fr` on a repo's own git, `library` (the Library's Python adapter,
//! and `library sync` over HTTP), `helper` (its arguments, refusals,
//! `--pair` and the loop that runs the desktop openers), `push test|ls`
//! (web push, over HTTP), `source` (the listing, add and rm, writing
//! config.json as `saveConfig` does), `spec` (status, sync, check, and
//! drift over HTTP), and every verb's `--help`, with output byte for byte
//! what the TypeScript CLI's was. A verb that reads the config refuses to
//! run, saying where and why, when config.json holds JSON JavaScript reads
//! and serde_json cannot (`store::config_unheld`), so a person can fix it.
//! `HTTP_VERBS` lists the HTTP verbs, `fr` and `peers`: each gets
//! `--backend` in its own arguments, as in index.ts, and `fr` refuses it
//! with its usage.
//! `--token` is read for every verb, as index.ts read it. A word in
//! `COMMANDS` that nothing here routes fails as index.ts's did: `unknown
//! command`, then the help. The TypeScript CLI is gone (2026-12-06);
//! docs/rust-port.md has the ledger.

mod api;
mod archify;
mod ask;
mod auth;
mod awake;
mod canopymcp;
mod capacity;
mod clips;
mod coordinator;
mod costs;
mod diagnosis;
mod drift;
mod floorplan;
mod fr;
mod groups;
mod health;
mod help;
mod helper;
mod helperd;
mod incubator;
mod issues;
mod jsdate;
mod kit;
mod land;
mod launch;
mod library;
mod libsync;
mod loadouts;
mod manager;
mod mapsection;
mod mcp;
mod newargs;
mod notes;
mod out;
mod pair;
mod peers;
mod people;
mod plugins;
mod prs;
mod ranger;
mod render;
mod run;
mod scenarios;
mod secrets;
mod sources;
mod spec;
mod sweep;
mod tenant;
mod transcripts;
mod ui;
mod understand;
mod webpush;
mod work;
mod workflow;
mod workspaces;
mod worktrees;

use canopy_core::git::{StatusOptions, get_status};
use canopy_core::gitwrite::{GitError, commit, drop_stale_copies, pull, push};
use canopy_core::pathx::resolve;
use canopy_core::route::{Routing, resolve_agent};
use canopy_core::scan::{DEFAULT_IGNORE, ScanOptions, scan};
use canopy_core::stalecopy::newest_stale;
use canopy_core::store::{load_config, load_config_value};
use canopy_core::suggest::{SuggestOptions, suggest_message};
use canopy_core::treelines::tree_lines;
use canopy_core::types::now_ms;
use canopy_core::version::{canopy_dir, read_build, version_line};
use std::process::ExitCode;

/// canopy's verbs (`COMMANDS` in the TypeScript CLI's index.ts). A first
/// argument that is none of these is the directory for the tree. A test
/// below fails when one of them routes nowhere.
pub const COMMANDS: &[&str] = &[
    "new",
    "incubator",
    "ranger",
    "sweep",
    "note",
    "notes",
    "people",
    "tenant",
    "tenants",
    "clip",
    "clips",
    "awake",
    "run",
    "runs",
    "groups",
    "health",
    "costs",
    "capacity",
    "loadouts",
    "coordinator",
    "manager",
    "kit",
    "plugins",
    "mcp",
    "land",
    "worktrees",
    "floorplan",
    "archify",
    "diagnosis",
    "understand",
    "fr",
    "queue",
    "collisions",
    "scenarios",
    "workflow",
    "pr",
    "prs",
    "work",
    "issues",
    "secrets",
    "library",
    "tree",
    "status",
    "ui",
    "helper",
    "auth",
    "commit",
    "suggest",
    "push",
    "pull",
    "open",
    "launch",
    "ws",
    "source",
    "sources",
    "peers",
    "spec",
    "help",
    "--help",
    "-h",
    "version",
    "--version",
    "-V",
];

/// What the Rust binary does with an argument list. A repo is the word as
/// typed, None when it was left out (a usage error, said at run time).
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    Tree {
        dir: String,
        dirty_only: bool,
    },
    Version,
    Commit {
        repo: Option<String>,
        message: Option<String>,
        all: bool,
        push: bool,
        ai: bool,
    },
    Suggest {
        repo: Option<String>,
    },
    Push {
        repo: Option<String>,
        drop_stale: bool,
    },
    Pull {
        repo: Option<String>,
    },
    /// One verb's lines from the help, or the whole help when it has none
    /// or no verb was named.
    Help {
        verb: Option<String>,
    },
    /// A verb that is a call to a backend, with the run's `--token` and the
    /// `--backend` it was pointed at.
    Http {
        verb: String,
        rest: Vec<String>,
        token: Option<String>,
        home_base: Option<String>,
    },
    /// `canopy library`: what follows the verb once `--token` is out, with
    /// the run's token and the `--backend` it was pointed at.
    Library {
        rest: Vec<String>,
        token: Option<String>,
        home_base: Option<String>,
    },
    /// `canopy helper`, which reads the whole command line itself.
    Helper {
        token: Option<String>,
        home_base: Option<String>,
    },
    /// `canopy source` or `sources`: the listing, add or rm, with `--token`
    /// left in (it names a Forgejo token's file there).
    Sources {
        rest: Vec<String>,
    },
    /// `canopy spec`, with the run's `--token` and the `--backend` it was
    /// pointed at, which `spec drift` asks.
    Spec {
        rest: Vec<String>,
        token: Option<String>,
        home_base: Option<String>,
    },
    Open(Vec<String>),
    Workspace(Vec<String>),
    Ui(Vec<String>),
    Launch(launch::LaunchArgs),
    /// a word in `COMMANDS` that nothing routes
    Unknown(String),
}

/// The verbs canopy-rs sends to a backend itself.
const HTTP_VERBS: &[&str] = &[
    "note",
    "notes",
    "awake",
    "issues",
    "pr",
    "prs",
    "scenarios",
    "sweep",
    "kit",
    "loadouts",
    "groups",
    "work",
    "land",
    "queue",
    "collisions",
    "floorplan",
    "archify",
    "diagnosis",
    "understand",
    "capacity",
    "costs",
    "plugins",
    "people",
    "clip",
    "clips",
    "worktrees",
    "fr",
    "workflow",
    "health",
    "run",
    "runs",
    "auth",
    "tenant",
    "tenants",
    "coordinator",
    "manager",
    "mcp",
    "secrets",
    "new",
    "incubator",
    "ranger",
    "peers",
];

/// `flag()` in index.ts: take a bare flag out of the arguments.
fn flag(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|a| a == name) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

/// `opt()` in index.ts: take a flag and the word after it, whatever that
/// word is; a flag with nothing after it stays where it is.
pub(crate) fn opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Some(value)
}

/// `asksHelp()` in core/help.ts: --help or -h before any `--`.
fn asks_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--help" || a == "-h")
}

fn plan(args: &[String]) -> Plan {
    let (cmd, rest) = match args.first() {
        Some(a) if COMMANDS.contains(&a.as_str()) => (Some(a.as_str()), &args[1..]),
        _ => (None, args),
    };
    // --help or -h after a verb prints its lines and runs nothing; library
    // has its own help
    if let Some(c) = cmd
        && c != "library"
        && asks_help(rest)
    {
        return Plan::Help {
            verb: Some(c.to_string()),
        };
    }
    // --token is every verb's except source's, which carries a Forgejo token
    if matches!(cmd, Some("source" | "sources")) {
        return Plan::Sources {
            rest: rest.to_vec(),
        };
    }
    let mut stripped = rest.to_vec();
    let token = opt(&mut stripped, "--token");
    let rest = stripped.as_slice();
    let pointed = rest.iter().position(|a| a == "--backend");
    match cmd {
        Some("help" | "--help" | "-h") => {
            return Plan::Help {
                verb: rest.first().cloned(),
            };
        }
        Some(verb) if HTTP_VERBS.contains(&verb) => {
            return Plan::Http {
                verb: verb.to_string(),
                rest: rest.to_vec(),
                token,
                home_base: pointed.and_then(|i| rest.get(i + 1).cloned()),
            };
        }
        Some("library") => {
            return Plan::Library {
                rest: rest.to_vec(),
                token,
                home_base: pointed.and_then(|i| rest.get(i + 1).cloned()),
            };
        }
        Some("open") => return Plan::Open(rest.to_vec()),
        Some("ws") => return Plan::Workspace(rest.to_vec()),
        Some("ui") => return Plan::Ui(rest.to_vec()),
        Some("launch") => return Plan::Launch(launch::parse(rest.to_vec())),
        Some("helper") => {
            return Plan::Helper {
                token,
                home_base: pointed.and_then(|i| rest.get(i + 1).cloned()),
            };
        }
        Some("spec") => {
            return Plan::Spec {
                rest: rest.to_vec(),
                token,
                home_base: pointed.and_then(|i| rest.get(i + 1).cloned()),
            };
        }
        _ => {}
    }
    // What is left runs on this machine and, as index.ts does, reads only
    // the first word left for its folder or repo: a --backend, another flag
    // or a second word after it changes nothing, and one in front of it is
    // taken for the folder.
    match cmd {
        None | Some("tree") | Some("status") => Plan::Tree {
            dir: rest.first().cloned().unwrap_or_else(|| ".".into()),
            dirty_only: cmd == Some("status"),
        },
        Some("version" | "--version" | "-V") => Plan::Version,
        Some("commit") => {
            // flags first, in index.ts's order, so `--all <repo>` never
            // reads "--all" as the repo
            let mut a = rest.to_vec();
            let all = flag(&mut a, "--all");
            let push = flag(&mut a, "--push");
            let ai = flag(&mut a, "--ai");
            let message = match opt(&mut a, "-m") {
                Some(m) => Some(m),
                None => opt(&mut a, "--message"),
            };
            Plan::Commit {
                repo: a.first().cloned(),
                message,
                all,
                push,
                ai,
            }
        }
        Some("suggest") => Plan::Suggest {
            repo: rest.first().cloned(),
        },
        Some("push") => {
            // web push's test and list, over HTTP; a repo by either name is ./test or ./ls
            if rest
                .first()
                .is_some_and(|w| webpush::PUSH_WORDS.contains(&w.as_str()))
            {
                return Plan::Http {
                    verb: "push".into(),
                    rest: rest.to_vec(),
                    token,
                    home_base: pointed.and_then(|i| rest.get(i + 1).cloned()),
                };
            }
            let mut a = rest.to_vec();
            let drop_stale = flag(&mut a, "--drop-stale");
            Plan::Push {
                repo: a.first().cloned(),
                drop_stale,
            }
        }
        Some("pull") => Plan::Pull {
            repo: rest.first().cloned(),
        },
        Some(other) => Plan::Unknown(other.to_string()),
    }
}

use render::use_color;

/// `scanOpts()` in index.ts: the scan settings the server uses, so both
/// honour the config's `ignore` and `maxDepth`.
fn scan_options() -> Result<ScanOptions, String> {
    let cfg = load_config().map_err(|e| e.to_string())?;
    let mut ignore: Vec<String> = DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect();
    ignore.extend(cfg.ignore);
    Ok(ScanOptions {
        max_depth: Some(cfg.max_depth),
        ignore: Some(ignore),
        tip_remotes: None,
    })
}

async fn tree(dir: &str, dirty_only: bool) -> Result<(), String> {
    let root = resolve(dir);
    let result = scan(&root, &scan_options()?).await?;
    let color = use_color();
    let text: Vec<String> = tree_lines(&result.root, &result.repos, dirty_only, now_ms())
        .iter()
        .map(|line| {
            line.iter()
                .map(|s| render::Paint { color }.seg(s))
                .collect()
        })
        .collect();
    println!("{}", text.join("\n"));
    Ok(())
}

fn git_err(e: GitError) -> String {
    e.message().to_string()
}

/// `canopy commit <repo> [-m msg] [--all] [--push]`, in index.ts's order:
/// the usage, the status read, the message, then something staged.
async fn commit_cmd(
    repo: Option<String>,
    message: Option<String>,
    all: bool,
    push_after: bool,
    ai: bool,
) -> Result<(), String> {
    let repo = resolve(&repo.ok_or("usage: canopy commit <repo>")?);
    let st = get_status(&repo, &StatusOptions::default()).await?;
    let mut message = message;
    if ai && message.as_deref().is_none_or(|m| m.is_empty()) {
        let agent = suggest_agent(&repo)?;
        let suggestion =
            suggest_message(&repo, &st.files, &agent, &SuggestOptions::default()).await?;
        let paint = render::Paint { color: use_color() };
        println!(
            "{} {}",
            paint.dim(&format!("message ({}):", suggestion.source.as_str())),
            suggestion.message
        );
        message = Some(suggestion.message);
    }
    let Some(message) = message.filter(|m| !m.is_empty()) else {
        return Err("pass -m \"message\" or --ai".into());
    };
    let staged = st.files.iter().any(|f| f.index != "." && !f.untracked);
    if !staged && !all {
        return Err("nothing staged — pass --all to stage everything".into());
    }
    println!("{}", commit(&repo, &message, all).await.map_err(git_err)?);
    if push_after {
        println!("{}", push(&repo).await.map_err(git_err)?);
    }
    Ok(())
}

fn suggest_agent(repo: &str) -> Result<serde_json::Value, String> {
    let config = load_config_value().map_err(|e| e.to_string())?;
    let routes = Routing::from_config(&config);
    Ok(resolve_agent(&routes, repo, "suggest", None, None).settings)
}

/// canopy suggest <repo>: status first, with no changes refused, then the
/// routed agent's message or the heuristic fallback.
async fn suggest_cmd(repo: Option<String>) -> Result<(), String> {
    let repo = resolve(&repo.ok_or("usage: canopy suggest <repo>")?);
    let st = get_status(&repo, &StatusOptions::default()).await?;
    if st.files.is_empty() {
        return Err("no changes to describe".into());
    }
    let agent = suggest_agent(&repo)?;
    let suggestion = suggest_message(&repo, &st.files, &agent, &SuggestOptions::default()).await?;
    println!("{}", suggestion.message);
    Ok(())
}

/// `canopy push <repo> [--drop-stale]`. With --drop-stale, a push refused
/// over an upstream amend (FR-048) drops the stale copy and pushes what is
/// left; without it the refusal says how.
async fn push_cmd(repo: Option<String>, drop_stale: bool) -> Result<(), String> {
    let arg = repo.ok_or("usage: canopy push <repo> [--drop-stale]")?;
    let repo = resolve(&arg);
    match push(&repo).await {
        Ok(out) => println!("{out}"),
        Err(GitError::StaleCopy { message, offer }) => {
            if !drop_stale {
                return Err(format!(
                    "{message}\n\nRun canopy push {arg} --drop-stale to drop it."
                ));
            }
            let moved = drop_stale_copies(&repo, &newest_stale(&offer.copies), &offer.onto)
                .await
                .map_err(git_err)?;
            println!("{}", moved.out);
            if moved.kept > 0 {
                println!("{}", push(&repo).await.map_err(git_err)?);
            }
        }
        Err(e) => return Err(git_err(e)),
    }
    Ok(())
}

async fn pull_cmd(repo: Option<String>) -> Result<(), String> {
    let repo = resolve(&repo.ok_or("usage: canopy pull <repo>")?);
    println!("{}", pull(&repo).await.map_err(git_err)?);
    Ok(())
}

/// What the TypeScript CLI did with a command's error: its words on stderr and
/// exit 1. Bun's console.error paints a string red when stderr is a
/// terminal and NO_COLOR is unset or empty, so this does too.
fn finish(r: Result<(), String>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            render::say_err(&e);
            ExitCode::FAILURE
        }
    }
}

/// A backend verb's lines on stdout, or its failure as `finish` says it.
fn finish_lines(r: Result<Vec<String>, String>) -> ExitCode {
    finish(r.map(|lines| {
        for line in lines {
            println!("{line}");
        }
    }))
}

async fn http_verb(
    verb: &str,
    rest: Vec<String>,
    token: Option<String>,
    home_base: Option<String>,
) -> ExitCode {
    let client = ask::Client::new(api::Caller::from_env(token, home_base));
    let caller = client.caller.clone();
    let mut o = out::Out::default();
    let r = match verb {
        "note" | "notes" => {
            return finish_lines(notes::note_cmd(rest, &caller, &client, now_ms() as f64).await);
        }
        "awake" => return finish_lines(awake::awake_cmd(rest, &caller, &client).await),
        "issues" => return finish_lines(issues::issues_cmd(rest, &caller, &client).await),
        "pr" | "prs" => return finish_lines(prs::pr_cmd(verb, rest, &caller, &client).await),
        "scenarios" => scenarios::scenarios_cmd(rest, &caller, &client, &mut o).await,
        "sweep" => sweep::sweep_cmd(rest, &caller, &client, &mut o, now_ms() as f64).await,
        "kit" => kit::kit_cmd(rest, &caller, &client, &mut o).await,
        "loadouts" => loadouts::loadouts_cmd(rest, &caller, &client, &mut o).await,
        "groups" => groups::groups_cmd(rest, &caller, &client, &mut o).await,
        "work" => {
            let cwd = std::env::current_dir()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into());
            work::work_cmd(rest, &caller, &client, &mut o, &cwd).await
        }
        "floorplan" | "archify" | "diagnosis" | "understand" => {
            let now = || now_ms() as f64;
            let clock = mapsection::Clock {
                now: &now,
                naps: true,
            };
            let cwd = mapsection::here();
            match verb {
                "floorplan" => {
                    floorplan::floorplan_cmd(rest, &caller, &client, &mut o, &cwd, &clock).await
                }
                "archify" => {
                    archify::archify_cmd(rest, &caller, &client, &mut o, &cwd, &clock).await
                }
                "diagnosis" => {
                    diagnosis::diagnosis_cmd(rest, &caller, &client, &mut o, &cwd, &clock).await
                }
                _ => understand::understand_cmd(rest, &caller, &client, &mut o, &cwd, &clock).await,
            }
        }
        "capacity" => {
            let tz = jiff::tz::TimeZone::system();
            capacity::capacity_cmd(
                rest,
                &caller,
                &client,
                &mut o,
                now_ms() as f64,
                &tz,
                use_color(),
            )
            .await
        }
        "costs" => costs::costs_cmd(rest, &caller, &client, &mut o, use_color()).await,
        "plugins" => plugins::plugins_cmd(rest, &caller, &client, &mut o).await,
        "people" => people::people_cmd(rest, &caller, &client, &mut o).await,
        "clip" | "clips" => {
            let host = clips::Real::new(caller.clone());
            let mut raw = Vec::new();
            let r = clips::clip_cmd(
                rest,
                &caller,
                &client,
                &host,
                &mut o,
                &mut raw,
                now_ms() as f64,
            )
            .await;
            // a file's bytes go to stdout as they are, before any line
            use std::io::Write as _;
            let _ = std::io::stdout().write_all(&raw);
            r
        }
        "worktrees" => {
            worktrees::worktrees_cmd(rest, &caller, &client, &mut o, worktrees::MERGE_POLL).await
        }
        "fr" => {
            let cwd = std::env::current_dir()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into());
            let env = |k: &str| std::env::var(k).ok();
            fr::fr_cmd(rest, &cwd, &env, now_ms(), &mut o).await
        }
        "workflow" => workflow::workflow_cmd(rest, &caller, &client, &mut o).await,
        "push" => webpush::push_cmd(rest, &caller, &client, &mut o, now_ms() as f64).await,
        "health" => {
            let say = |line: String| println!("{line}");
            let env = health::HealthEnv {
                paint: health::Paint { color: use_color() },
                now: now_ms() as f64,
                live: &say,
            };
            health::health_cmd(rest, &caller, &client, &mut o, &env).await
        }
        "run" | "runs" => {
            let mut env = run::RunEnv {
                cwd: run::here(),
                now: now_ms() as f64,
                warned: Vec::new(),
            };
            let r = if verb == "run" {
                run::run_cmd(rest, &caller, &client, &mut o, &mut env).await
            } else {
                run::runs_cmd(rest, &caller, &client, &mut o, &env.cwd).await
            };
            // a start's line on stdout, then what it says on stderr after it
            let code = finish_out(o, r);
            for w in &env.warned {
                render::say_err(w);
            }
            return code;
        }
        "auth" => {
            // a login's pair code goes out the moment it is known
            let say = |line: String| println!("{line}");
            let env = auth::AuthEnv::new(render::Paint { color: use_color() }, &say);
            auth::auth_cmd(rest, &caller, &client, &mut o, &env).await
        }
        "coordinator" => coordinator::coordinator_cmd(rest, &caller, &client, &mut o).await,
        "manager" => {
            // memory set - reads what stdin holds, all of it
            let stdin = || {
                use std::io::Read as _;
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map(|_| text)
                    .map_err(|e| e.to_string())
            };
            let when = |ms: f64| jsdate::locale_string(ms);
            let env = manager::ManagerEnv {
                stdin: &stdin,
                when: &when,
            };
            manager::manager_cmd(rest, &caller, &client, &mut o, &env).await
        }
        "tenant" | "tenants" => {
            let host = tenant::Real {
                client: ask::Client::new(caller.clone()),
            };
            tenant::tenant_cmd(rest, &host, &mut o).await
        }
        "mcp" => {
            // each reply is a line of its own, written as it is made
            let mut write = |line: String| {
                use std::io::Write as _;
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{line}");
                let _ = stdout.flush();
            };
            let env = mcp::McpEnv::from_process();
            mcp::mcp_cmd(
                rest,
                &caller,
                &client,
                &mut o,
                env,
                tokio::io::stdin(),
                &mut write,
            )
            .await
        }
        "secrets" => {
            let mut lines = secrets::HiddenLines::default();
            let mut read = |prompt: &str| lines.read(prompt);
            let p = render::Paint { color: use_color() };
            secrets::secrets_cmd(rest, &caller, &client, &mut read, &mut o, p).await
        }
        "new" => {
            let p = render::Paint { color: use_color() };
            incubator::new_cmd(rest, &caller, &client, &mut o, &|n| render::say_err(n), p).await
        }
        "incubator" => {
            let cwd = std::env::current_dir()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into());
            let p = render::Paint { color: use_color() };
            incubator::incubator_cmd(rest, &caller, &client, &mut o, &cwd, p).await
        }
        "ranger" => {
            let p = render::Paint { color: use_color() };
            ranger::ranger_cmd(rest, &caller, &client, &mut o, p).await
        }
        "peers" => {
            let mut rest = rest;
            let (root, sub) = peers::split(&mut rest);
            if sub.as_deref() == Some("gate") {
                // git's own GIT_* channel never reaches what the gate starts
                canopy_core::exec::forget_env_prefix("GIT_");
                let env = peers::GateEnv::from_process();
                return match peers::gate_cmd(root, &env, &mut o).await {
                    Ok(Some(code)) => ExitCode::from(code.clamp(0, 255) as u8),
                    r => finish_out(o, r.map(|_| ())),
                };
            }
            match load_config() {
                Ok(cfg) => peers::peers_cmd(rest, root, &cfg, &caller, &client, &mut o).await,
                Err(e) => Err(canopy_core::fserr::bun_message(
                    &e,
                    "open",
                    &canopy_core::store::config_path(),
                )),
            }
        }
        _ => land::land_cmd(verb, rest, &caller, &client, &mut o).await,
    };
    finish_out(o, r)
}

/// `canopy library`: `sync` over HTTP, any other command the Library's
/// adapter with this terminal, exiting with its code.
async fn library_verb(
    rest: Vec<String>,
    token: Option<String>,
    home_base: Option<String>,
) -> ExitCode {
    if libsync::is_library_sync(&rest) {
        let client = ask::Client::new(api::Caller::from_env(token, home_base));
        let caller = client.caller.clone();
        let mut o = out::Out::default();
        let r = libsync::library_sync_cmd(rest, &caller, &client, &mut o, now_ms() as f64).await;
        return finish_out(o, r);
    }
    let mut a = rest;
    let root = resolve(&opt(&mut a, "--root").unwrap_or_else(|| ".".into()));
    let config = canopy_core::store::config_dir();
    match library::library_command(&root, &a, &canopy_dir(), &config) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => finish(Err(e)),
    }
}

/// `canopy helper`: its refusals, `--pair`, then the loop until a signal.
async fn helper_verb(
    args: &[String],
    token: Option<String>,
    home_base: Option<String>,
) -> ExitCode {
    let caller = api::Caller::from_env(token, home_base);
    let env_backend = std::env::var("CANOPY_BACKEND").ok();
    let p = match helper::parse(args, env_backend.as_deref(), &caller) {
        Ok(p) => p,
        Err(e) => return finish(Err(e)),
    };
    let client = ask::Client::new(caller);
    let paint = render::Paint { color: use_color() };
    if p.pair
        && let Err(e) = helper::pair_now(&p, &client, paint).await
    {
        return finish(Err(e));
    }
    finish(helper::run_loop(&p, client, paint).await)
}

/// A verb's kept stdout, then its failure as `finish` says it, or exit 1
/// for a verb that set `process.exitCode`.
fn finish_out(o: out::Out, r: Result<(), String>) -> ExitCode {
    use std::io::Write as _;
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(o.text.as_bytes());
    let _ = stdout.flush();
    match r {
        Err(e) => finish(Err(e)),
        Ok(()) if o.failed => ExitCode::FAILURE,
        Ok(()) => ExitCode::SUCCESS,
    }
}

/// What a verb that reads config.json says when serde_json cannot hold the
/// file (`store::config_unheld`): where it is and why, for a person to fix.
fn unheld_refusal(path: &str, why: &str) -> String {
    format!("canopy: cannot read {path}: {why}. Fix that value in the file and run this again.")
}

/// What `canopy <verb>` says of a verb in `COMMANDS` that nothing routes,
/// as index.ts's `default:` said it.
fn unknown_command(cmd: &str, color: bool) -> String {
    format!("unknown command: {cmd}\n\n{}", help::help(color))
}

/// Whether a plan reads config.json, so a file serde_json cannot hold is
/// refused rather than moved aside.
fn reads_config(p: &Plan) -> bool {
    match p {
        Plan::Tree { .. }
        | Plan::Sources { .. }
        | Plan::Open(_)
        | Plan::Workspace(_)
        | Plan::Ui(_)
        | Plan::Launch(_) => true,
        Plan::Suggest { .. } => true,
        Plan::Commit { ai, .. } => *ai,
        Plan::Spec { rest, .. } => rest.first().is_none_or(|s| s == "status"),
        Plan::Http { verb, .. } => verb == "tenant" || verb == "tenants",
        _ => false,
    }
}

/// `canopy spec ...` on this machine.
async fn spec_verb(
    rest: Vec<String>,
    token: Option<String>,
    home_base: Option<String>,
) -> ExitCode {
    let client = ask::Client::new(api::Caller::from_env(token, home_base));
    let caller = client.caller.clone();
    let mut o = out::Out::default();
    let paint = drift::painted(render::Paint { color: use_color() });
    let r = spec::spec_cmd(
        rest,
        scan_options,
        &caller,
        &client,
        &mut o,
        now_ms() as f64,
        &paint,
    )
    .await;
    finish_out(o, r)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let planned = plan(&args);
    if reads_config(&planned)
        && let Some(why) = canopy_core::store::config_unheld()
    {
        eprintln!(
            "{}",
            unheld_refusal(&canopy_core::store::config_path(), &why)
        );
        return ExitCode::FAILURE;
    }
    // a server's secrets leave this process's env before the runtime starts
    // a thread, so no run, check or command it starts inherits them
    // (`startenv.rs`, as startServer deletes them from process.env)
    if matches!(planned, Plan::Ui(_)) {
        canopy_core::startenv::scrub();
    }
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run(args, planned)),
        Err(e) => {
            eprintln!("canopy-rs: cannot start the async runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<String>, planned: Plan) -> ExitCode {
    match planned {
        Plan::Unknown(cmd) => {
            eprintln!("{}", unknown_command(&cmd, use_color()));
            ExitCode::FAILURE
        }
        Plan::Ui(rest) => ui::command(rest).await.unwrap_or_else(|e| finish(Err(e))),
        Plan::Launch(args) => {
            finish_lines(launch::command(args, render::Paint { color: use_color() }).await)
        }
        Plan::Open(rest) => finish(workspaces::open(&canopy_core::desk::Here, rest).await),
        Plan::Workspace(rest) => finish_lines(
            workspaces::command(
                &canopy_core::desk::Here,
                rest,
                render::Paint { color: use_color() },
            )
            .await,
        ),
        Plan::Version => {
            println!("canopy {}", version_line(&read_build(&canopy_dir())));
            ExitCode::SUCCESS
        }
        Plan::Tree { dir, dirty_only } => finish(tree(&dir, dirty_only).await),
        Plan::Commit {
            repo,
            message,
            all,
            push,
            ai,
        } => finish(commit_cmd(repo, message, all, push, ai).await),
        Plan::Suggest { repo } => finish(suggest_cmd(repo).await),
        Plan::Push { repo, drop_stale } => finish(push_cmd(repo, drop_stale).await),
        Plan::Pull { repo } => finish(pull_cmd(repo).await),
        Plan::Help { verb } => {
            let text = verb.as_deref().and_then(help::verb_help);
            println!("{}", text.unwrap_or_else(|| help::help(use_color())));
            ExitCode::SUCCESS
        }
        Plan::Http {
            verb,
            rest,
            token,
            home_base,
        } => http_verb(&verb, rest, token, home_base).await,
        Plan::Library {
            rest,
            token,
            home_base,
        } => library_verb(rest, token, home_base).await,
        Plan::Helper { token, home_base } => helper_verb(&args, token, home_base).await,
        Plan::Sources { rest } => finish_lines(sources::source_cmd(
            rest,
            &canopy_core::store::config_dir(),
            render::Paint { color: use_color() },
        )),
        Plan::Spec {
            rest,
            token,
            home_base,
        } => spec_verb(rest, token, home_base).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn what_runs_here_and_what_goes_to_typescript() {
        assert_eq!(
            plan(&args(&[])),
            Plan::Tree {
                dir: ".".into(),
                dirty_only: false
            }
        );
        assert_eq!(
            plan(&args(&["~/dev"])),
            Plan::Tree {
                dir: "~/dev".into(),
                dirty_only: false
            }
        );
        assert_eq!(
            plan(&args(&["tree", "/x"])),
            Plan::Tree {
                dir: "/x".into(),
                dirty_only: false
            }
        );
        assert_eq!(
            plan(&args(&["status"])),
            Plan::Tree {
                dir: ".".into(),
                dirty_only: true
            }
        );
        assert_eq!(plan(&args(&["-V"])), Plan::Version);
        assert_eq!(plan(&args(&["version"])), Plan::Version);
        assert_eq!(
            plan(&args(&["--token", "x"])),
            Plan::Tree {
                dir: ".".into(),
                dirty_only: false
            },
            "the token goes, as index.ts takes it"
        );
        // index.ts reads the first word left and nothing after it
        let tree = |dir: &str, dirty_only: bool| Plan::Tree {
            dir: dir.into(),
            dirty_only,
        };
        assert_eq!(plan(&args(&["tree", "a", "b"])), tree("a", false));
        assert_eq!(plan(&args(&["status", "a", "--json"])), tree("a", true));
        assert_eq!(
            plan(&args(&["a", "--backend", "http://x"])),
            tree("a", false)
        );
        assert_eq!(plan(&args(&["ui"])), Plan::Ui(vec![]));
        assert_eq!(plan(&args(&["ui", "--token", "t"])), Plan::Ui(vec![]));
        assert_eq!(plan(&args(&["version", "--json"])), Plan::Version);
        assert_eq!(plan(&args(&["-V", "--backend", "http://x"])), Plan::Version);
        assert_eq!(
            plan(&args(&["tree", "--backend", "http://x"])),
            tree("--backend", false),
            "a local verb never asks a backend; index.ts takes the flag for the folder"
        );
    }

    #[test]
    fn launch_jobs_and_edits_use_the_native_launcher() {
        assert!(matches!(
            plan(&args(&["launch", "repo", "--run", "start here"])),
            Plan::Launch(native) if native.lines["run"] == "start here"
        ));
        assert!(matches!(
            plan(&args(&["launch", "repo", "--run", "start here", "v1"])),
            Plan::Launch(_)
        ));
        for job in [&["--pr", "12"][..], &["--here"], &["--rm", "pr:3"]] {
            let mut command = vec!["launch", "repo", "--run", "start here"];
            command.extend_from_slice(job);
            assert!(matches!(plan(&args(&command)), Plan::Launch(_)));
        }
    }

    #[test]
    fn help_is_answered_here_for_every_verb_but_library() {
        let help = |v: Option<&str>| Plan::Help {
            verb: v.map(String::from),
        };
        assert_eq!(plan(&args(&["tree", "--help"])), help(Some("tree")));
        assert_eq!(plan(&args(&["runs", "start", "-h"])), help(Some("runs")));
        assert_eq!(
            plan(&args(&["ui", "x", "--", "-h"])),
            Plan::Ui(args(&["x", "--", "-h"])),
            "after -- it belongs to another program"
        );
        assert_eq!(
            plan(&args(&["library", "--help"])),
            Plan::Library {
                rest: args(&["--help"]),
                token: None,
                home_base: None,
            },
            "the adapter's own help"
        );
        assert_eq!(plan(&args(&["help"])), help(None));
        assert_eq!(plan(&args(&["--help"])), help(None));
        assert_eq!(plan(&args(&["help", "note"])), help(Some("note")));
        assert_eq!(
            plan(&args(&["help", "--token", "t", "pr"])),
            help(Some("pr"))
        );
        assert_eq!(plan(&args(&["help", "--help"])), help(Some("help")));
        assert_eq!(
            plan(&args(&["source", "add", "--help"])),
            help(Some("source"))
        );
    }

    #[test]
    fn a_backend_verb_carries_the_token_and_the_backend_it_was_pointed_at() {
        assert_eq!(
            plan(&args(&[
                "note",
                "add",
                "x",
                "--token",
                "t",
                "--backend",
                "http://b:1"
            ])),
            Plan::Http {
                verb: "note".into(),
                rest: args(&["add", "x", "--backend", "http://b:1"]),
                token: Some("t".into()),
                home_base: Some("http://b:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["prs", "--backend"])),
            Plan::Http {
                verb: "prs".into(),
                rest: args(&["--backend"]),
                token: None,
                home_base: None,
            }
        );
        assert_eq!(
            plan(&args(&["awake", "--token"])),
            Plan::Http {
                verb: "awake".into(),
                rest: args(&["--token"]),
                token: None,
                home_base: None,
            },
            "a --token with nothing after it stays, as opt() leaves it"
        );
        assert_eq!(
            plan(&args(&["sources", "add", "--token", "f"])),
            Plan::Sources {
                rest: args(&["add", "--token", "f"])
            }
        );
        assert_eq!(plan(&args(&["source"])), Plan::Sources { rest: vec![] });
        assert_eq!(plan(&args(&["sources"])), Plan::Sources { rest: vec![] });
        assert_eq!(
            plan(&args(&["source", "--token", "t"])),
            Plan::Sources {
                rest: args(&["--token", "t"])
            },
            "source keeps --token, so it is an unknown command there"
        );
    }

    #[test]
    fn spec_runs_here_with_the_token_and_the_backend_it_was_pointed_at() {
        assert_eq!(
            plan(&args(&[
                "spec",
                "drift",
                "--token",
                "t",
                "--backend",
                "http://b:1"
            ])),
            Plan::Spec {
                rest: args(&["drift", "--backend", "http://b:1"]),
                token: Some("t".into()),
                home_base: Some("http://b:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["spec"])),
            Plan::Spec {
                rest: vec![],
                token: None,
                home_base: None,
            }
        );
        assert_eq!(
            plan(&args(&["spec", "sync", "--help"])),
            Plan::Help {
                verb: Some("spec".into())
            }
        );
        assert!(reads_config(&plan(&args(&["spec"]))));
        assert!(reads_config(&plan(&args(&["spec", "status", "x"]))));
        assert!(!reads_config(&plan(&args(&["spec", "check"]))));
        assert!(reads_config(&plan(&args(&["tenant", "register"]))));
        assert!(!reads_config(&plan(&args(&["note"]))));
    }

    #[test]
    fn the_second_batch_of_backend_verbs_runs_here() {
        for verb in [
            "scenarios",
            "sweep",
            "kit",
            "loadouts",
            "groups",
            "work",
            "land",
            "queue",
            "collisions",
        ] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert_eq!(plan(&args(&["ui"])), Plan::Ui(vec![]));
        assert_eq!(
            plan(&args(&["peers", "gate", "--root", "dev", "--token", "t"])),
            Plan::Http {
                verb: "peers".into(),
                rest: args(&["gate", "--root", "dev"]),
                token: Some("t".into()),
                home_base: None,
            }
        );
    }

    #[test]
    fn secrets_new_incubator_and_ranger_run_here_secrets_recover_too() {
        for verb in ["secrets", "new", "incubator", "ranger"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert!(matches!(
            plan(&args(&["secrets", "--json", "status"])),
            Plan::Http { .. }
        ));
        assert!(matches!(
            plan(&args(&["secrets", "recover", "x", "--out", "d"])),
            Plan::Http { verb, .. } if verb == "secrets"
        ));
        assert_eq!(
            plan(&args(&["secrets", "--json", "--token", "t", "recover"])),
            Plan::Http {
                verb: "secrets".into(),
                rest: args(&["--json", "recover"]),
                token: Some("t".into()),
                home_base: None,
            }
        );
        assert_eq!(
            plan(&args(&["new", "x", "--backend", "http://b:1"])),
            Plan::Http {
                verb: "new".into(),
                rest: args(&["x", "--backend", "http://b:1"]),
                token: None,
                home_base: Some("http://b:1".into()),
            }
        );
    }

    #[test]
    fn the_map_section_verbs_run_here() {
        for verb in ["floorplan", "archify", "diagnosis", "understand"] {
            assert!(
                matches!(plan(&args(&[verb, "app"])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
            assert_eq!(
                plan(&args(&[verb, "app", "--help"])),
                Plan::Help {
                    verb: Some(verb.into())
                }
            );
        }
    }

    #[test]
    fn capacity_costs_and_plugins_run_here() {
        for verb in ["capacity", "costs", "plugins"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
    }

    #[test]
    fn people_clip_and_worktrees_run_here() {
        for verb in ["people", "clip", "clips", "worktrees"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert_eq!(
            plan(&args(&["worktrees", "--help"])),
            Plan::Help {
                verb: Some("worktrees".into())
            }
        );
    }

    #[test]
    fn fr_workflow_and_health_run_here_with_their_own_backend_flag() {
        for verb in ["fr", "workflow", "health"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert_eq!(
            plan(&args(&[
                "health",
                "--backend",
                "http://x:1",
                "--token",
                "t"
            ])),
            Plan::Http {
                verb: "health".into(),
                rest: args(&["--backend", "http://x:1"]),
                token: Some("t".into()),
                home_base: Some("http://x:1".into()),
            }
        );
    }

    #[test]
    fn run_and_runs_run_here_with_their_own_backend_flag() {
        for verb in ["run", "runs"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert_eq!(
            plan(&args(&["run", "x", "--", "-h"])),
            Plan::Http {
                verb: "run".into(),
                rest: args(&["x", "--", "-h"]),
                token: None,
                home_base: None,
            },
            "after -- it belongs to another program"
        );
        assert_eq!(
            plan(&args(&[
                "run",
                "show",
                "ab12cd34",
                "--token",
                "t",
                "--backend",
                "http://x:1"
            ])),
            Plan::Http {
                verb: "run".into(),
                rest: args(&["show", "ab12cd34", "--backend", "http://x:1"]),
                token: Some("t".into()),
                home_base: Some("http://x:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["runs", "child", "--help"])),
            Plan::Help {
                verb: Some("runs".into())
            }
        );
    }

    #[test]
    fn auth_tenant_coordinator_manager_and_mcp_run_here() {
        for verb in ["auth", "tenant", "tenants", "coordinator", "manager", "mcp"] {
            assert!(
                matches!(plan(&args(&[verb])), Plan::Http { verb: v, .. } if v == verb),
                "{verb}"
            );
        }
        assert_eq!(
            plan(&args(&[
                "auth",
                "login",
                "--backend",
                "http://b:1",
                "--token",
                "t"
            ])),
            Plan::Http {
                verb: "auth".into(),
                rest: args(&["login", "--backend", "http://b:1"]),
                token: Some("t".into()),
                home_base: Some("http://b:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["mcp", "--help"])),
            Plan::Help {
                verb: Some("mcp".into())
            }
        );
    }

    #[test]
    fn library_and_helper_run_here_with_their_token_and_backend() {
        assert_eq!(
            plan(&args(&[
                "library",
                "--token",
                "t",
                "--root",
                "/x",
                "sync",
                "--backend",
                "http://b:1"
            ])),
            Plan::Library {
                rest: args(&["--root", "/x", "sync", "--backend", "http://b:1"]),
                token: Some("t".into()),
                home_base: Some("http://b:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["library", "index", "--backend", "http://b:1"])),
            Plan::Library {
                rest: args(&["index", "--backend", "http://b:1"]),
                token: None,
                home_base: Some("http://b:1".into()),
            },
            "a --backend is the adapter's word, and still the home base"
        );
        assert_eq!(
            plan(&args(&["helper", "--pair", "--backend", "http://b:1"])),
            Plan::Helper {
                token: None,
                home_base: Some("http://b:1".into()),
            }
        );
        assert_eq!(
            plan(&args(&["helper", "--help"])),
            Plan::Help {
                verb: Some("helper".into())
            }
        );
    }

    #[test]
    fn commit_reads_its_flags_as_index_ts_does() {
        let commit =
            |repo: Option<&str>, message: Option<&str>, all: bool, push: bool| Plan::Commit {
                repo: repo.map(String::from),
                message: message.map(String::from),
                all,
                push,
                ai: false,
            };
        assert_eq!(
            plan(&args(&["commit", "--all", "r", "-m", "fix it"])),
            commit(Some("r"), Some("fix it"), true, false)
        );
        assert_eq!(
            plan(&args(&["commit", "-m", "-starts-with-dash", "--push", "r"])),
            commit(Some("r"), Some("-starts-with-dash"), false, true)
        );
        assert_eq!(
            plan(&args(&["commit", "r", "--message", "m"])),
            commit(Some("r"), Some("m"), false, false)
        );
        // -m wins and --message is left behind, after the repo
        assert_eq!(
            plan(&args(&["commit", "r", "-m", "a", "--message", "b"])),
            commit(Some("r"), Some("a"), false, false)
        );
        assert_eq!(plan(&args(&["commit"])), commit(None, None, false, false));
        assert_eq!(
            plan(&args(&["commit", "r", "-m", "-h"])),
            Plan::Help {
                verb: Some("commit".into())
            },
            "index.ts asks for help before it reads -m"
        );
        assert_eq!(
            plan(&args(&["commit", "r", "--token", "t"])),
            commit(Some("r"), None, false, false)
        );
        assert_eq!(
            plan(&args(&["commit", "r", "-m", "x", "--backend", "http://b"])),
            commit(Some("r"), Some("x"), false, false)
        );
        assert_eq!(
            plan(&args(&["commit", "r", "--ai"])),
            Plan::Commit {
                repo: Some("r".into()),
                message: None,
                all: false,
                push: false,
                ai: true,
            }
        );
        assert_eq!(
            plan(&args(&["suggest", "r"])),
            Plan::Suggest {
                repo: Some("r".into())
            }
        );
        assert_eq!(plan(&args(&["suggest"])), Plan::Suggest { repo: None });
        assert_eq!(
            plan(&args(&["commit", "--backend", "http://b", "r"])),
            commit(Some("--backend"), None, false, false),
            "index.ts reads --backend as the repo"
        );
        assert_eq!(
            plan(&args(&["commit", "r", "-m"])),
            commit(Some("r"), None, false, false),
            "a bare -m stays behind the repo and gives no message"
        );
    }

    #[test]
    fn push_and_pull_take_a_repo_and_web_push_asks_the_backend() {
        assert_eq!(
            plan(&args(&["push", "r", "--drop-stale"])),
            Plan::Push {
                repo: Some("r".into()),
                drop_stale: true
            }
        );
        assert_eq!(
            plan(&args(&["push"])),
            Plan::Push {
                repo: None,
                drop_stale: false
            }
        );
        assert_eq!(
            plan(&args(&[
                "push",
                "test",
                "--token",
                "t",
                "--backend",
                "http://b"
            ])),
            Plan::Http {
                verb: "push".into(),
                rest: args(&["test", "--backend", "http://b"]),
                token: Some("t".into()),
                home_base: Some("http://b".into()),
            },
            "web push runs here"
        );
        assert!(matches!(plan(&args(&["push", "ls"])), Plan::Http { verb, .. } if verb == "push"));
        assert_eq!(
            plan(&args(&["push", "r", "--force"])),
            Plan::Push {
                repo: Some("r".into()),
                drop_stale: false
            }
        );
        assert_eq!(
            plan(&args(&["pull", "r"])),
            Plan::Pull {
                repo: Some("r".into())
            }
        );
        assert_eq!(
            plan(&args(&["pull", "r", "--rebase"])),
            Plan::Pull {
                repo: Some("r".into())
            }
        );
        assert_eq!(
            plan(&args(&[
                "push",
                "r",
                "--backend",
                "http://b",
                "--drop-stale"
            ])),
            Plan::Push {
                repo: Some("r".into()),
                drop_stale: true
            }
        );
        assert_eq!(
            plan(&args(&["pull", "r", "--backend"])),
            Plan::Pull {
                repo: Some("r".into())
            }
        );
        assert_eq!(
            plan(&args(&["pull", "--backend", "http://b", "r"])),
            Plan::Pull {
                repo: Some("--backend".into())
            }
        );
        assert_eq!(
            plan(&args(&["pull", "--help"])),
            Plan::Help {
                verb: Some("pull".into())
            }
        );
    }

    #[test]
    fn every_verb_in_the_command_list_routes_somewhere() {
        for verb in COMMANDS {
            let planned = plan(&args(&[verb]));
            assert!(!matches!(planned, Plan::Unknown(_)), "{verb}: {planned:?}");
        }
        // a word that is no verb is the folder for the tree
        assert_eq!(
            plan(&args(&["nope"])),
            Plan::Tree {
                dir: "nope".into(),
                dirty_only: false
            }
        );
    }

    #[test]
    fn an_unrouted_verb_says_so_then_the_help_as_index_ts_did() {
        let said = unknown_command("frob", false);
        assert_eq!(
            said,
            format!("unknown command: frob\n\n{}", help::help(false))
        );
        assert!(said.contains("\n\ncanopy"), "{said}");
    }

    #[test]
    fn a_config_serde_cannot_hold_is_refused_naming_the_file_and_why() {
        let why = canopy_core::store::config_unheld_in(r#"{"port": 1e400}"#).unwrap();
        assert_eq!(
            unheld_refusal("/h/.config/canopy/config.json", &why),
            "canopy: cannot read /h/.config/canopy/config.json: number out of range at line 1 column 14. Fix that value in the file and run this again."
        );
        assert!(reads_config(&plan(&args(&["tree"]))));
    }
}
