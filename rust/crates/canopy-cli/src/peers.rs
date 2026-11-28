//! `canopy peers` (the peers case of src/cli/index.ts, and
//! src/cli/peersroot.ts): status, init, sync, take, track and seed on this
//! machine's clones, and the gate a peer's ssh key runs. The passes are
//! canopy-core's peersync.rs; this reads the config, finds the root, runs
//! the subcommand and words what it did as the TypeScript does.
//!
//! The root is never the current folder: `--root` wins, else the backend
//! at `--backend` (or $CANOPY_API) is asked `GET /api/peers` through
//! `ask::Client`'s one-address `fetch`, with the TypeScript's ten-second
//! timeout, and must be this machine's own. The gate (`peers gate`) asks
//! no backend: `gate_cmd` checks the forced command, then reads the config
//! without writing it, and runs git-upload-pack with stdio of its own or
//! answers one of the three queries. Clearing git's own `GIT_*` channel
//! from what the gate starts is the process's business, so main does it
//! (`exec::forget_env_prefix`) before calling `gate_cmd`.

use crate::api::Caller;
use crate::ask::Ask;
use crate::out::Out;
use canopy_core::js::{template, truthy};
use canopy_core::pathx::{join, resolve};
use canopy_core::peers::{HIDE_RUNS, PeerRole, peer_settings};
use canopy_core::peersync::{
    GateCommand, PassOptions, TakeHow, base64_of, current_branch, gate_command, init_repo,
    is_linked_worktree, seed_repo, serve_list, serve_seed, serve_seeds, sync_all, take_wip,
    track_branch,
};
use canopy_core::scan::{DEFAULT_IGNORE, SEEDS_DIR, ScanOptions, launch_source, scan_source};
use canopy_core::seedgit::set_seed_roots;
use canopy_core::seedmirror::mirror_refusal;
use canopy_core::store::{CanopyConfig, load_config_read_only};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "usage: canopy peers status|sync [id]|init|take|track|seed|gate";
const SET_UP: &str = "canopy: set self and peers in the config first (see docs/superpowers/specs/2026-09-23-peer-sync-design.md)";

/// What GET /api/peers said, or why it said nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum PeersAnswer {
    /// `self` as it came (null when absent), and `root` when present
    Said {
        self_name: Value,
        root: Option<Value>,
    },
    Not(String),
}

/// `peersRoot()`: which folder `canopy peers init|sync|take|track|seed`
/// works on. The root decides where a missing repo gets cloned, so it is
/// never the current folder: run from inside one repo, that once cloned a
/// peer's whole workspace into it. `--root` wins; otherwise the running
/// backend says which folder it scans, as long as it is this machine's own
/// backend.
pub fn peers_root(
    flag: Option<&str>,
    self_name: &str,
    backend: &str,
    answer: &PeersAnswer,
) -> Result<String, String> {
    if let Some(f) = flag {
        return Ok(f.to_string());
    }
    let pass = "pass --root <the folder canopy ui scans>";
    let (said, root) = match answer {
        PeersAnswer::Not(reason) => {
            return Err(format!(
                "no --root, and {backend} could not say which folder it scans ({reason}); {pass}"
            ));
        }
        PeersAnswer::Said { self_name, root } => (self_name, root),
    };
    if said.as_str() != Some(self_name) {
        let who = if said.is_null() {
            "unnamed".to_string()
        } else {
            template(Some(said))
        };
        return Err(format!(
            "the backend at {backend} is {who}, not this machine ({self_name}); {pass}"
        ));
    }
    match root.as_ref().and_then(Value::as_str) {
        Some(r) if !r.is_empty() => Ok(r.to_string()),
        _ => Err(format!(
            "the backend at {backend} does not say which folder it scans; {pass}"
        )),
    }
}

/// The backend's answer to `GET /api/peers`, as the TypeScript's own fetch
/// reads it: a 2xx with a truthy JSON body is its `self` and `root`;
/// anything else is the body's `error`, or the status it answered.
async fn ask_peers(ask: &impl Ask, backend: &str) -> PeersAnswer {
    match ask
        .fetch(
            "GET",
            backend,
            "/api/peers",
            None,
            Some(Duration::from_secs(10)),
        )
        .await
    {
        Err(words) => PeersAnswer::Not(words),
        Ok(res) => {
            let body = res.json();
            if res.ok() && truthy(body.as_ref()) {
                let b = body.unwrap_or(Value::Null);
                PeersAnswer::Said {
                    self_name: b.get("self").cloned().unwrap_or(Value::Null),
                    root: b.get("root").cloned(),
                }
            } else {
                let error = body
                    .as_ref()
                    .and_then(|b| b.get("error"))
                    .filter(|e| !e.is_null());
                PeersAnswer::Not(match error {
                    Some(e) => template(Some(e)),
                    None => format!("it answered {}", res.status),
                })
            }
        }
    }
}

/// Repo ids under the launch root, read the same way `tree` scans it, less
/// the linked worktrees peer sync leaves alone.
async fn launch_ids(root: &str, cfg: &CanopyConfig) -> Result<Vec<String>, String> {
    let mut ignore: Vec<String> = DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect();
    ignore.extend(cfg.ignore.iter().cloned());
    let repos = scan_source(
        &launch_source(root),
        &ScanOptions {
            max_depth: Some(cfg.max_depth),
            ignore: Some(ignore),
            tip_remotes: None,
        },
    )
    .await?;
    Ok(repos
        .into_iter()
        .filter(|r| !is_linked_worktree(&r.path))
        .map(|r| r.id)
        .collect())
}

fn role_word(r: PeerRole) -> &'static str {
    match r {
        PeerRole::Git => "git",
        PeerRole::Mirror => "mirror",
    }
}

/// `to.slice(0, 8)`.
fn short(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
}

/// Every subcommand but the gate, with `--root` already taken out of
/// `args` and the config read.
pub async fn peers_cmd(
    mut args: Vec<String>,
    root_flag: Option<String>,
    cfg: &CanopyConfig,
    caller: &Caller,
    ask: &impl Ask,
    o: &mut Out,
) -> Result<(), String> {
    let sub = args.first().cloned();
    let st = peer_settings(&cfg.raw);
    // Every subcommand but status and the gate itself needs the feature on
    // (or dry): status is a diagnostic ("is this configured at all?") and
    // the gate is what a peer's ssh key runs, unrelated to this machine's
    // own sync mode.
    if st.sync == "off" && sub.as_deref() != Some("status") {
        return Err("canopy: peer sync is off".into());
    }
    let Some(self_name) = st.self_name.clone().filter(|_| !st.peers.is_empty()) else {
        return Err(SET_UP.into());
    };
    if sub.as_deref() == Some("status") {
        o.line(format!("self: {self_name}  sync: {}", st.sync));
        for p in &st.peers {
            let repos = p
                .repos
                .as_ref()
                .map(|r| format!("  ({})", r.join(", ")))
                .unwrap_or_default();
            o.line(format!(
                "  {}  {}  {}:{}{repos}",
                p.name,
                role_word(p.role),
                p.alias.as_deref().unwrap_or("null"),
                p.root
            ));
        }
        return Ok(());
    }
    let backend = caller.api_base(crate::opt(&mut args, "--backend").as_deref());
    let answer = match root_flag {
        None => ask_peers(ask, &backend).await,
        Some(_) => PeersAnswer::Not("not asked".into()),
    };
    let picked = peers_root(root_flag.as_deref(), &self_name, &backend, &answer)
        .map_err(|e| format!("canopy: {e}"))?;
    let root_dir = std::fs::canonicalize(resolve(&picked))
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| format!("canopy: {picked} is not a folder on this machine"))?;
    let dry = st.sync != "on";
    let word = |a: usize| args.get(a).filter(|w| !w.is_empty()).cloned();
    match sub.as_deref() {
        Some("init") => {
            let ids = launch_ids(&root_dir, cfg).await?;
            for id in &ids {
                init_repo(&join(&root_dir, id), id, &st.peers, dry).await;
            }
            let verb = if dry { "would set" } else { "set" };
            o.line(format!("{verb} peer remotes in {} repos", ids.len()));
        }
        Some("sync") => {
            let only = match word(1) {
                Some(a) if !a.starts_with("--") => vec![a],
                _ => launch_ids(&root_dir, cfg).await?,
            };
            let opts = PassOptions {
                self_name,
                peers: st.peers.clone(),
                seed: st.seed.clone(),
                dry,
                root: root_dir.clone(),
                skip: None,
                ssh: None,
            };
            let r = sync_all(only, Arc::new(opts), 4).await;
            for s in &r.seen {
                let state = if s.ok {
                    "ok".to_string()
                } else {
                    format!("offline ({})", s.error.as_deref().unwrap_or(""))
                };
                o.line(format!("{}: {state}", s.name));
            }
            for c in &r.cloned {
                o.line(format!("cloned {c}"));
            }
            for f in &r.failed {
                o.line(format!("failed to clone {}: {}", f.id, f.error));
            }
            for (id, s) in &r.states {
                for m in &s.moved {
                    o.line(format!(
                        "{id}: {} → {} from {}",
                        m.branch,
                        short(&m.to),
                        m.peer
                    ));
                }
                for w in s.would.iter().flatten() {
                    o.line(format!(
                        "{id}: would move {} → {} from {}",
                        w.branch,
                        short(&w.to),
                        w.peer
                    ));
                }
                for d in &s.diverged {
                    o.line(format!(
                        "{id}: {} diverged from {} (↑{} ↓{})",
                        d.branch, d.peer, d.behind, d.ahead
                    ));
                }
                if let Some(e) = s.error.as_deref().filter(|e| !e.is_empty()) {
                    o.line(format!("{id}: {e}"));
                }
            }
            if dry {
                o.line(format!("peerSync is {}: nothing was written", st.sync));
            }
        }
        Some("take") => {
            let (Some(id), Some(peer)) = (word(1), word(2)) else {
                return Err("usage: canopy peers take <id> <peer> [branch]".into());
            };
            let repo = join(&root_dir, &id);
            let branch = match args.get(3) {
                Some(b) => Some(b.clone()),
                None => current_branch(&repo).await,
            };
            let Some(branch) = branch.filter(|b| !b.is_empty()) else {
                return Err("HEAD is detached; name a branch".into());
            };
            let r = take_wip(&repo, &peer, &branch).await?;
            o.line(match r.how {
                TakeHow::Present => "WIP is already in HEAD: nothing to take".to_string(),
                TakeHow::Files => "WIP checked out as uncommitted files".to_string(),
                TakeHow::Branch => format!("WIP is on branch {}", r.branch.unwrap_or_default()),
            });
        }
        Some("track") => {
            let (Some(id), Some(peer), Some(branch)) = (word(1), word(2), word(3)) else {
                return Err("usage: canopy peers track <id> <peer> <branch>".into());
            };
            track_branch(&join(&root_dir, &id), &peer, &branch).await?;
            o.line(format!("{branch} now points at {peer}/{branch}"));
        }
        Some("seed") => {
            let Some(id) = word(1) else {
                return Err("usage: canopy peers seed <id>".into());
            };
            let wrote = seed_repo(&join(&root_dir, &id), &id, &st.peers, &st.seed, dry).await;
            if wrote.is_empty() {
                o.line("nothing to seed");
            } else {
                let verb = if dry { "would seed" } else { "seeded" };
                o.line(format!("{verb} {}", wrote.join(", ")));
            }
        }
        _ => {
            return Err(format!(
                "unknown peers command: {}\n\n{USAGE}",
                sub.as_deref().unwrap_or("undefined")
            ));
        }
    }
    Ok(())
}

/// What the gate reads of its environment: the forced command ssh hands
/// over, HOME and PATH, and the few variables git-upload-pack gets.
#[derive(Debug, Clone, Default)]
pub struct GateEnv {
    /// $SSH_ORIGINAL_COMMAND, "" when unset
    pub command: String,
    pub home: String,
    pub path: String,
    /// GIT_PROTOCOL, LANG and LC_ALL, each when set
    pub keep: Vec<(String, String)>,
}

impl GateEnv {
    pub fn from_process() -> Self {
        let var = |k: &str| std::env::var(k).ok();
        GateEnv {
            command: var("SSH_ORIGINAL_COMMAND").unwrap_or_default(),
            home: var("HOME").unwrap_or_default(),
            path: var("PATH").unwrap_or_default(),
            keep: ["GIT_PROTOCOL", "LANG", "LC_ALL"]
                .into_iter()
                .filter_map(|k| var(k).map(|v| (k.to_string(), v)))
                .collect(),
        }
    }
}

/// `canopy peers gate --root dir`: what a peer key's authorized_keys entry
/// runs. Ok(Some(code)) is git-upload-pack's exit, its stdio the
/// process's own; Ok(None) is an answer in `o`; Err is a refusal, worded
/// `canopy-peer: ...`.
pub async fn gate_cmd(
    root_flag: Option<String>,
    env: &GateEnv,
    o: &mut Out,
) -> Result<Option<i32>, String> {
    let peer_err = |e: String| format!("canopy-peer: {e}");
    let root_arg = root_flag.unwrap_or_else(|| "dev".into());
    let root_abs = resolve(&if root_arg.starts_with('/') {
        root_arg
    } else {
        join(&env.home, &root_arg)
    });
    // Validate the command before anything else touches the config: a
    // refused command (a shell, a path outside the root) must stay refused
    // even when this machine's config is broken.
    let cmd = gate_command(&env.command, &root_abs, &env.home).map_err(peer_err)?;
    // A seed's .git is written by agents, and upload-pack reads its config,
    // so the gate never opens one: a seed is answered with canopy's mirror
    // of it. The guard's seeds roots are set as well, as defense in depth
    // for the git the queries run in this process.
    let seeds_abs = join(&root_abs, SEEDS_DIR);
    let seeds_real = std::fs::canonicalize(&seeds_abs)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| seeds_abs.clone());
    if seeds_real == seeds_abs {
        set_seed_roots(&[seeds_abs]);
    } else {
        set_seed_roots(&[seeds_abs, seeds_real]);
    }
    if let GateCommand::UploadPack {
        mirror: Some(slug), ..
    } = &cmd
        && let Some(refused) = mirror_refusal(&root_abs, slug)
    {
        return Err(peer_err(refused));
    }
    // Read-only: a peer's request must never write this machine's own
    // files, and a config that is there but will not read refuses every
    // command rather than falling back to defaults, which would serve
    // peers nobody configured.
    let cfg = load_config_read_only().ok_or("canopy-peer: config unreadable")?;
    let seed = peer_settings(&cfg.raw).seed;
    match cmd {
        GateCommand::UploadPack { path, mirror } => {
            // Only what git-upload-pack needs, explicitly: the whole
            // environment would also pass git's GIT_CONFIG_* channel. The
            // flag hides a branch run's run/* branches from every peer.
            let mut c = std::process::Command::new("git");
            c.env_clear()
                .env("PATH", &env.path)
                .env("HOME", &env.home)
                .envs(env.keep.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .args(["-c", HIDE_RUNS, "upload-pack"]);
            // a mirror is opened as itself, with no suffix probed past it
            if mirror.is_some() {
                c.arg("--strict");
            }
            c.arg(&path);
            let status = c
                .status()
                .map_err(|_| peer_err("Executable not found in $PATH: \"git\"".into()))?;
            use std::os::unix::process::ExitStatusExt as _;
            let code = status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
            Ok(Some(code))
        }
        GateCommand::List => {
            let list = serve_list(&root_abs, cfg.max_depth).await;
            o.line(serde_json::to_string(&list).unwrap_or_default());
            Ok(None)
        }
        GateCommand::Seeds { id } => {
            let files = serve_seeds(&root_abs, &id, &seed).await.map_err(peer_err)?;
            o.line(serde_json::to_string(&files).unwrap_or_default());
            Ok(None)
        }
        GateCommand::Seed { id, file } => {
            let bytes = serve_seed(&root_abs, &id, &file, &seed)
                .await
                .map_err(peer_err)?;
            o.line(base64_of(&bytes));
            Ok(None)
        }
    }
}

/// `--root` out of the arguments and the subcommand after it, as index.ts
/// reads them before anything else.
pub fn split(args: &mut Vec<String>) -> (Option<String>, Option<String>) {
    let root = crate::opt(args, "--root");
    (root, args.first().cloned())
}

#[cfg(test)]
mod tests;
