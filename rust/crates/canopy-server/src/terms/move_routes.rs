//! The shell move/resume routes (`src/server/index.ts`'s move half).
//!
//! The policy and git decisions live in `canopy-core::session_move` and
//! `canopy-core::peersync`; this module only joins them to the live tmux
//! shell table and to HTTP.  A move record is deliberately kept on `Terms`
//! while an agent stops and while its snapshot is saved, so a page may lose
//! the response and still finish or undo the same move.

use super::{
    Json, MoveRecord, MoveStage, SEED_AGENT_REFUSAL, TYPE_BEAT, TermInfo, Terms, lock, refuse,
};
use axum::body::Bytes;
use axum::extract::Request;
use axum::extract::{Extension, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use canopy_core::actions::busy_with;
use canopy_core::harness::is_harness;
use canopy_core::keep::resume_line;
use canopy_core::peers::{Peer, PeerRole, peer_settings};
use canopy_core::peersync::{
    FetchOutcome, PassOptions, PassSeen, ResetDone, TakeHow, current_branch, fetch_peer, has_work,
    init_repo, is_busy, is_dirty, is_linked_worktree, reset_blocker, reset_tree, snapshot_wip,
    sync_repo, take_wip, tree_is,
};
use canopy_core::route::{LaunchPick, Routing, resolve_agent};
use canopy_core::scan::is_seed_path;
use canopy_core::session_move::{
    EndAgentOptions, MOVE_MAX, MoveFileList, PaneAgent, PaneDriver, PlaceError, PlaceHomes,
    PlaceTranscript, end_agent, move_file_list, place_transcript, rewrite_transcript,
    transcript_conflict,
};
use canopy_core::sessions::{
    claude_home_in, codex_home_in, is_session_id, newest_transcript, transcript_file,
};
use canopy_core::term::{TermSize, is_term_id, term_place, term_size_json};
use canopy_core::tmux::{TmuxMeta, keys_args, send_line_args as tmux_send_line_args};
use canopy_core::types::{LAUNCH_SOURCE, Repo, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

type MoveResult<T> = Result<T, Box<Response>>;

fn move_error(response: Response) -> Box<Response> {
    Box::new(response)
}

const MOVE_DRY: &str = "peer sync is in dry mode; a move needs it on";
const NOT_SAVED: &str = "the agent stopped but its work was not saved; resume here";
const CALLED_OFF: &str = "the move was called off; nothing was reset";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveOut {
    pub session: String,
    pub harness: String,
    pub path: String,
    pub branch: String,
    pub head: String,
    pub name: String,
    pub wip: Option<String>,
    #[serde(rename = "move")]
    pub move_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MovePlan {
    session: String,
    harness: String,
    path: String,
    branch: String,
    head: String,
    name: String,
    transcript_bytes: u64,
    prompt: Option<String>,
    #[serde(serialize_with = "canopy_core::runtypes::jsnum::ser")]
    at: f64,
    #[serde(flatten)]
    files: MoveFileList,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MoveCheck {
    pub(super) ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) reason: String,
    pub(super) path: String,
    pub(super) existing: bool,
}

#[derive(Debug, Clone)]
struct RepoMove {
    info: TermInfo,
    repo: Repo,
    tmux: Vec<String>,
}

#[derive(Debug, Clone)]
struct SessionMove {
    session: String,
    file: String,
    name: String,
}

struct ResumeSpec<'a> {
    term: &'a str,
    place: &'static str,
    session: &'a str,
    harness: &'a str,
    size: TermSize,
}

#[derive(Debug, Clone)]
pub(super) struct MoveMeta {
    pub(super) session: String,
    pub(super) harness: String,
    pub(super) path: String,
    pub(super) branch: String,
    pub(super) head: String,
    pub(super) name: String,
    pub(super) wip: Option<String>,
    pub(super) from: String,
    pub(super) term: String,
    pub(super) place: &'static str,
    pub(super) size: TermSize,
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn trim(s: &str) -> String {
    s.trim().to_string()
}

fn short(s: &str) -> &str {
    s.get(..7).unwrap_or(s)
}

fn mtime_ms(metadata: &std::fs::Metadata) -> f64 {
    metadata
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|at| at.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

async fn repo_for(s: &crate::app::AppState, id: &str) -> MoveResult<Repo> {
    s.result
        .read()
        .await
        .repos
        .iter()
        .find(|repo| repo.id == id)
        .cloned()
        .ok_or_else(|| move_error(refuse(404, &format!("unknown repo: {id}"))))
}

fn peerable(_s: &crate::app::AppState, repo: &Repo) -> bool {
    repo.source == LAUNCH_SOURCE
        && repo.host.is_none()
        && repo.forge.is_none()
        && repo.error.is_none()
        && !is_linked_worktree(&repo.path)
}

fn not_there(from: &str, name: &str, branch: &str) -> String {
    format!(
        "{from} could not be reached for {name}, or its {branch} is not where the move says (is the repo filed under the same folder on both machines?)"
    )
}

pub(super) fn fetch_refusal(
    got: FetchOutcome,
    from: &str,
    name: &str,
    branch: &str,
) -> Option<String> {
    match got {
        FetchOutcome::Ok => None,
        FetchOutcome::Missing => Some(not_there(from, name, branch)),
        FetchOutcome::Unreachable(error) | FetchOutcome::Error(error) => {
            Some(format!("{from} could not be reached for {name} ({error})"))
        }
    }
}

fn move_peer(settings: &canopy_core::peers::PeerSettings, from: &str) -> MoveResult<Peer> {
    settings
        .peers
        .iter()
        .find(|peer| peer.name == from && peer.role == PeerRole::Git)
        .cloned()
        .ok_or_else(|| move_error(refuse(404, &format!("no git peer named {from}"))))
}

fn move_settings(s: &crate::app::AppState) -> MoveResult<canopy_core::peers::PeerSettings> {
    let raw = (s.config)()
        .map_err(|error| move_error(refuse(500, &error)))?
        .raw;
    let settings = peer_settings(&raw);
    if settings.self_name.is_none() {
        return Err(move_error(refuse(
            400,
            "peers are not set up: no self in the config",
        )));
    }
    if settings.sync == "off" {
        return Err(move_error(refuse(409, "peer sync is off")));
    }
    Ok(settings)
}

async fn move_shell(s: &crate::app::AppState, t: &Terms, term: &str) -> MoveResult<RepoMove> {
    t.ensure_loaded().await;
    if crate::scope_refs::ranger_ref(s, term)
        || crate::scope_refs::task_repo(s, term).await.is_some()
        || lock(&t.live)
            .get(term)
            .is_some_and(|l| l.info.task.is_some())
    {
        return Err(move_error(refuse(400, "only a plain shell moves")));
    }
    let info = match lock(&t.live).get(term) {
        Some(l) if !l.ending() => l.info.clone(),
        _ => return Err(move_error(refuse(404, "no such shell"))),
    };
    let repo = repo_for(s, &info.repo_id).await?;
    if !peerable(s, &repo) {
        return Err(move_error(refuse(
            400,
            "a move covers local repos under the launch root",
        )));
    }
    if is_seed_path(&s.root, &repo.path) {
        return Err(move_error(refuse(400, SEED_AGENT_REFUSAL)));
    }
    let Some(tmux) = t.tmux.clone() else {
        return Err(move_error(refuse(400, "a move needs tmux shells")));
    };
    Ok(RepoMove { info, repo, tmux })
}

async fn transcript_for(
    t: &Terms,
    harness: &str,
    path: &str,
    session: &str,
) -> Option<canopy_core::sessions::TranscriptFile> {
    let claude = claude_home_in(&t.env);
    let codex = codex_home_in(&t.env);
    transcript_file(harness, path, session, Some(&claude), Some(&codex), None).await
}

pub(super) fn session_from_file(file: &str) -> Option<String> {
    let name = file.rsplit('/').next()?.strip_suffix(".jsonl")?;
    (name.len() >= 36)
        .then(|| name[name.len() - 36..].to_string())
        .filter(|id| is_session_id(id))
}

async fn move_session(
    t: &Terms,
    path: &str,
    harness: &str,
    asked: Option<&str>,
) -> MoveResult<SessionMove> {
    if asked.is_some_and(|session| !is_session_id(session)) {
        return Err(move_error(refuse(
            404,
            &format!("that {harness} conversation is not filed under {path} here"),
        )));
    }
    if let Some(session) = asked {
        let Some(found) = transcript_for(t, harness, path, session).await else {
            return Err(move_error(refuse(
                404,
                &format!("that {harness} conversation is not filed under {path} here"),
            )));
        };
        return Ok(SessionMove {
            session: session.to_string(),
            name: found.name,
            file: found.file,
        });
    }
    let Some(file) = newest_transcript(harness, path, &t.env).await else {
        return Err(move_error(refuse(
            404,
            &format!("no {harness} transcript in {path}"),
        )));
    };
    let Some(session) = session_from_file(&file) else {
        return Err(move_error(refuse(
            404,
            &format!("no {harness} transcript in {path}"),
        )));
    };
    let Some(found) = transcript_for(t, harness, path, &session).await else {
        return Err(move_error(refuse(
            404,
            &format!("no {harness} transcript in {path}"),
        )));
    };
    Ok(SessionMove {
        session,
        file: found.file,
        name: found.name,
    })
}

async fn move_files(path: &str) -> MoveFileList {
    let result = canopy_core::exec::git(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=traditional",
        ],
    )
    .await;
    move_file_list(&result.stdout)
}

async fn move_blocker(
    path: &str,
    name: &str,
    from: &str,
    branch: &str,
    head: &str,
) -> Option<String> {
    let theirs = canopy_core::exec::git(
        path,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/remotes/{from}/{branch}"),
        ],
    )
    .await;
    if theirs.code != 0 || trim(&theirs.stdout) != head {
        return Some(not_there(from, name, branch));
    }
    if is_busy(path).await {
        return Some(format!("{name} has a merge, rebase or similar in progress"));
    }
    let on = current_branch(path).await;
    if on.as_deref() != Some(branch) {
        return Some(format!(
            "{name} is on {} here, not {branch}",
            on.as_deref().unwrap_or("a detached HEAD")
        ));
    }
    let here = canopy_core::exec::git(path, &["rev-parse", "HEAD"]).await;
    let here = trim(&here.stdout);
    if here != head {
        return Some(format!(
            "{name} is at {} here and {} there, and a sync could not bring it level",
            short(&here),
            short(head)
        ));
    }
    if is_dirty(path).await {
        return Some(format!("{name} has uncommitted changes here"));
    }
    None
}

async fn other_agent_at(
    s: &crate::app::AppState,
    t: &Terms,
    base: &[String],
    term: &str,
    path: &str,
) -> Option<String> {
    let ids = t.live_ids();
    for id in ids {
        if id == term {
            continue;
        }
        let skip = lock(&t.live)
            .get(&id)
            .is_none_or(|live| live.ending() || live.info.task.is_some() || live.info.path != path);
        if skip
            || crate::scope_refs::ranger_ref(s, &id)
            || crate::scope_refs::task_repo(s, &id).await.is_some()
        {
            continue;
        }
        let Some(pane) = t.pane_info(base, &id).await else {
            continue;
        };
        if super::pane_agent(&pane).await.is_some() {
            return Some(id);
        }
    }
    None
}

async fn assert_movable(
    s: &crate::app::AppState,
    t: &Terms,
    base: &[String],
    term: &str,
    path: &str,
) -> MoveResult<()> {
    if other_agent_at(s, t, base, term, path).await.is_some() {
        return Err(move_error(refuse(
            409,
            "an agent runs in another shell at this repo; a move would take the tree from under it",
        )));
    }
    if !is_dirty(path).await {
        return Ok(());
    }
    if let Some(blocker) = reset_blocker(path).await {
        return Err(move_error(refuse(
            409,
            &format!("{blocker}, so the move could not clean up here after it"),
        )));
    }
    Ok(())
}

/// The tmux pane as a `PaneDriver` for core's stop sequence.
struct MovePane {
    terms: Arc<Terms>,
    base: Vec<String>,
    term: String,
}

impl PaneDriver for MovePane {
    fn keys<'a>(
        &'a self,
        keys: &'a [&'a str],
        literal: bool,
    ) -> canopy_core::session_move::BoxFut<'a, ()> {
        Box::pin(async move {
            let argv = keys_args(&self.base, &self.term, keys, literal);
            let _ = self.terms.run(&argv, 10_000).await;
        })
    }

    fn agent<'a>(&'a self) -> canopy_core::session_move::BoxFut<'a, PaneAgent> {
        Box::pin(async move {
            if let Some(pane) = self.terms.pane_info(&self.base, &self.term).await {
                return super::pane_agent(&pane)
                    .await
                    .map(|name| PaneAgent::Harness(name.to_string()))
                    .unwrap_or(PaneAgent::Shell);
            }
            // A session that vanished while out was waiting is treated as
            // back at a shell; the caller notices its move record disappeared
            // and answers CALLED_OFF rather than touching a missing pane.
            if lock(&self.terms.live)
                .get(&self.term)
                .is_none_or(|live| live.ending())
            {
                PaneAgent::Shell
            } else {
                PaneAgent::Unread
            }
        })
    }
}

async fn stop_for_move(
    s: &crate::app::AppState,
    t: &Arc<Terms>,
    move_id: &str,
    term: &str,
    shell: &RepoMove,
    body: &Bytes,
) -> MoveResult<(MoveOut, String)> {
    let body = match crate::routes::object_body(body) {
        Ok(body) => Value::Object(body),
        Err(_) => return Err(move_error(refuse(400, "session and harness are required"))),
    };
    let Some(session) = text(&body, "session").filter(|id| is_session_id(id)) else {
        return Err(move_error(refuse(400, "session and harness are required")));
    };
    let Some(harness) = text(&body, "harness").filter(|h| is_harness(h)) else {
        return Err(move_error(refuse(400, "session and harness are required")));
    };
    let settings = move_settings(s)?;
    if let Some(run) = s.runs.runner.active_for(&shell.repo.id) {
        return Err(move_error(refuse(
            409,
            &busy_with(&shell.repo.name, &run.verb),
        )));
    }
    if s.flows.flows.active_for(&shell.repo.id).is_some() {
        return Err(move_error(refuse(409, "a workflow is running here")));
    }
    let Some(branch) = current_branch(&shell.info.path).await else {
        return Err(move_error(refuse(
            409,
            "a detached HEAD: a move needs a branch",
        )));
    };
    assert_movable(s, t, &shell.tmux, term, &shell.info.path).await?;
    let Some(found) = transcript_for(t, harness, &shell.info.path, session).await else {
        return Err(move_error(refuse(
            404,
            &format!("no {harness} conversation under that id at this repo"),
        )));
    };
    let pane = MovePane {
        terms: t.clone(),
        base: shell.tmux.clone(),
        term: term.to_string(),
    };
    let stopped = end_agent(&pane, harness, EndAgentOptions::default())
        .await
        .map_err(|error| move_error(refuse(error.status, &error.message)))?;
    if !stopped {
        return Err(move_error(refuse(
            409,
            "the agent did not quit within 20 s; nothing else was touched",
        )));
    }
    if !lock(&t.moving)
        .get(term)
        .is_some_and(|record| record.move_id == move_id)
    {
        return Err(move_error(refuse(409, CALLED_OFF)));
    }
    let head = trim(
        &canopy_core::exec::git(&shell.info.path, &["rev-parse", "HEAD"])
            .await
            .stdout,
    );
    Ok((
        MoveOut {
            session: session.to_string(),
            harness: harness.to_string(),
            path: shell.info.path.clone(),
            branch,
            head,
            name: found.name,
            wip: None,
            move_id: move_id.to_string(),
        },
        settings.self_name.unwrap_or_default(),
    ))
}

fn record_is(t: &Terms, term: &str, move_id: &str, stage: MoveStage) -> bool {
    lock(&t.moving)
        .get(term)
        .is_some_and(|record| record.move_id == move_id && record.stage == stage)
}

/// Forget only the move that a route read.  Finish and undo both await tmux
/// and git; a newer move may claim the same shell during that time and must
/// not be erased by the older request's cleanup.
fn remove_move_if(t: &Terms, term: &str, move_id: &str) -> bool {
    let mut moving = lock(&t.moving);
    if moving
        .get(term)
        .is_some_and(|record| record.move_id == move_id)
    {
        moving.remove(term);
        true
    } else {
        false
    }
}

fn own_move(t: &Terms, term: &str, move_id: Option<&str>) -> MoveResult<Option<MoveRecord>> {
    let record = lock(&t.moving).get(term).cloned();
    if let Some(record) = &record
        && record.move_id != move_id.unwrap_or("")
    {
        return Err(move_error(refuse(
            409,
            "another move has that shell in hand",
        )));
    }
    Ok(record)
}

pub(super) fn parse_move_meta(raw: &Value) -> Result<MoveMeta, &'static str> {
    let Some(obj) = raw.as_object() else {
        return Err("malformed meta");
    };
    let Some(session) = obj
        .get("session")
        .and_then(Value::as_str)
        .filter(|v| is_session_id(v))
    else {
        return Err("malformed meta");
    };
    let Some(harness) = obj
        .get("harness")
        .and_then(Value::as_str)
        .filter(|v| is_harness(v))
    else {
        return Err("malformed meta");
    };
    let (Some(path), Some(branch), Some(head), Some(name), Some(from), Some(term)) = (
        obj.get("path").and_then(Value::as_str),
        obj.get("branch").and_then(Value::as_str),
        obj.get("head").and_then(Value::as_str),
        obj.get("name").and_then(Value::as_str),
        obj.get("from").and_then(Value::as_str),
        obj.get("term")
            .and_then(Value::as_str)
            .filter(|v| is_term_id(v)),
    ) else {
        return Err("malformed meta");
    };
    let wip = match obj.get("wip") {
        Some(Value::Null) => None,
        Some(Value::String(value))
            if value.len() == 40
                && value
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
        {
            Some(value.clone())
        }
        _ => return Err("wip must be a commit or null"),
    };
    let place = term_place(obj.get("place").and_then(Value::as_str));
    Ok(MoveMeta {
        session: session.to_string(),
        harness: harness.to_string(),
        path: path.to_string(),
        branch: branch.to_string(),
        head: head.to_string(),
        name: name.to_string(),
        wip,
        from: from.to_string(),
        term: term.to_string(),
        place,
        size: term_size_json(obj.get("cols"), obj.get("rows")),
    })
}

async fn need_harness(s: &crate::app::AppState, harness: &str, path: &str) -> MoveResult<()> {
    if let Some(why) = harness_reason(s, harness, path)? {
        return Err(move_error(refuse(400, &why)));
    }
    Ok(())
}

fn harness_reason(
    s: &crate::app::AppState,
    harness: &str,
    path: &str,
) -> MoveResult<Option<String>> {
    let raw = (s.config)()
        .map_err(|error| move_error(refuse(500, &error)))?
        .raw;
    Ok(crate::flows::harness_refusal(s, &raw, harness, path))
}

async fn peer_serialized_fetch(
    s: &crate::app::AppState,
    repo: &Repo,
    settings: &canopy_core::peers::PeerSettings,
    peer: &Peer,
) -> FetchOutcome {
    init_repo(&repo.path, &repo.id, &settings.peers, false).await;
    let opts = Arc::new(PassOptions {
        self_name: settings.self_name.clone().unwrap_or_default(),
        peers: settings.peers.clone(),
        seed: settings.seed.clone(),
        dry: false,
        root: s.root.clone(),
        skip: None,
        ssh: Some(canopy_core::peersync::git_ssh_command(&s.config_dir)),
    });
    let _ = sync_repo(&repo.id, opts, Arc::new(PassSeen::default())).await;
    fetch_peer(
        &repo.path,
        &repo.id,
        peer,
        &[(
            "GIT_SSH_COMMAND".to_string(),
            canopy_core::peersync::git_ssh_command(&s.config_dir),
        )],
    )
    .await
}

async fn landed(repo: &Repo, wip: &Option<String>) -> bool {
    match wip {
        Some(wip) => is_dirty(&repo.path).await && tree_is(&repo.path, wip).await.unwrap_or(false),
        None => false,
    }
}

async fn resume_term(
    s: &Arc<crate::app::AppState>,
    t: &Arc<Terms>,
    repo: &Repo,
    spec: ResumeSpec<'_>,
) -> MoveResult<TermInfo> {
    if repo.host.is_some() {
        return Err(move_error(refuse(
            400,
            "conversations are read off this machine; a repo on another host has none here",
        )));
    }
    if transcript_for(t, spec.harness, &repo.path, spec.session)
        .await
        .is_none()
    {
        return Err(move_error(refuse(
            404,
            &format!(
                "no {} conversation under that id at this repo",
                spec.harness
            ),
        )));
    }
    if lock(&t.live).contains_key(spec.term) {
        return Err(move_error(refuse(409, "that shell name is taken")));
    }
    if t.kept_now(s).await.iter().any(|kept| kept.id == spec.term) {
        return Err(move_error(refuse(409, "that shell name is taken")));
    }
    if let Some(base) = t.tmux.as_deref()
        && t.has_session(base, spec.term).await
    {
        return Err(move_error(refuse(409, "that shell name is taken")));
    }
    need_harness(s, spec.harness, &repo.path).await?;
    let raw = (s.config)()
        .map_err(|error| move_error(refuse(500, &error)))?
        .raw;
    let settings = resolve_agent(
        &Routing::from_config(&raw),
        &repo.path,
        "shell",
        Some(&LaunchPick::Harness(spec.harness.to_string())),
        None,
    )
    .settings;
    let env = t.line_env(s, &repo.id, &repo.path, spec.term).await;
    let line = resume_line(spec.harness, spec.session, Some(&settings), &env);
    let handle = (s.gates.chan && canopy_core::host::parse_locator(&repo.path).host.is_none())
        .then(|| canopy_core::term::shell_handle(&repo.name, spec.term));
    let at = now_ms();
    let info = TermInfo {
        id: spec.term.to_string(),
        repo_id: repo.id.clone(),
        path: repo.path.clone(),
        place: spec.place.to_string(),
        attached: false,
        viewers: vec![],
        started_at: at,
        ranger: false,
        restored_at: None,
        handle: handle.clone(),
        task: None,
        label: None,
        who: None,
    };
    match t.tmux.clone() {
        Some(base) => {
            let env = t.session_env(s, &repo.id, &repo.path, spec.term, None);
            let meta = TmuxMeta {
                id: spec.term.to_string(),
                repo_id: repo.id.clone(),
                path: repo.path.clone(),
                place: spec.place.to_string(),
                handle: handle.clone(),
                label: None,
                env,
            };
            t.new_session(&base, &meta, spec.size, None)
                .await
                .map_err(|error| move_error(refuse(500, &error)))?;
            lock(&t.live).insert(spec.term.to_string(), super::Live::new(info.clone()));
            t.tell_terms(s);
            tokio::time::sleep(TYPE_BEAT).await;
            let sent = t
                .run(&tmux_send_line_args(&base, spec.term, &line), 10_000)
                .await;
            if sent.code != 0 {
                return Err(move_error(refuse(
                    502,
                    "tmux did not answer; nothing was typed",
                )));
            }
        }
        None => {
            let input = super::plain::open_resume(
                s, t, &repo.id, &repo.name, &repo.path, spec.term, spec.place, spec.size,
            )
            .map_err(|error| move_error(refuse(500, &error.to_string())))?;
            tokio::time::sleep(TYPE_BEAT).await;
            let _ = input.send(super::plain::PtyIn::Write(
                format!("{line}{}", canopy_core::tmux::LINE_END).into_bytes(),
            ));
        }
    }
    let devices = s.presence.devices();
    Ok(lock(&t.live)
        .get(spec.term)
        .map(|live| t.info_of(live, &devices))
        .unwrap_or(info))
}

/// `GET /api/terms/move/plan`.
pub(crate) async fn plan(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
) -> Response {
    let term = query(&uri, "term").unwrap_or_default();
    let shell = match move_shell(&s, &t, &term).await {
        Ok(shell) => shell,
        Err(error) => return *error,
    };
    if let Err(error) = move_settings(&s) {
        return *error;
    }
    let Some(pane) = t.pane_info(&shell.tmux, &term).await else {
        return refuse(502, "tmux did not answer");
    };
    let Some(harness) = super::pane_agent(&pane).await else {
        return refuse(409, "no agent runs in that shell");
    };
    let Some(branch) = current_branch(&shell.info.path).await else {
        return refuse(409, "a detached HEAD: a move needs a branch");
    };
    if let Err(error) = assert_movable(&s, &t, &shell.tmux, &term, &shell.info.path).await {
        return *error;
    }
    let head = trim(
        &canopy_core::exec::git(&shell.info.path, &["rev-parse", "HEAD"])
            .await
            .stdout,
    );
    let session = match move_session(
        &t,
        &shell.info.path,
        harness,
        query(&uri, "session").as_deref(),
    )
    .await
    {
        Ok(session) => session,
        Err(error) => return *error,
    };
    let metadata = match tokio::fs::metadata(&session.file).await {
        Ok(metadata) => metadata,
        Err(_) => return refuse(404, "the transcript is gone"),
    };
    if metadata.len() as usize > MOVE_MAX {
        return refuse(413, "the transcript is over 64 MB");
    }
    let prompt = canopy_core::sessions::agent_sessions(&shell.info.path, 200)
        .await
        .into_iter()
        .find(|entry| entry.id == session.session)
        .and_then(|entry| entry.prompt);
    Json(MovePlan {
        session: session.session,
        harness: harness.to_string(),
        path: shell.info.path,
        branch,
        head,
        name: session.name,
        transcript_bytes: metadata.len(),
        prompt,
        at: mtime_ms(&metadata),
        files: move_files(&shell.repo.path).await,
    })
    .into_response()
}

/// `POST /api/terms/move/out`.
pub(crate) async fn out(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let term = query(&uri, "term").unwrap_or_default();
    let move_id = query(&uri, "move");
    let shell = match move_shell(&s, &t, &term).await {
        Ok(shell) => shell,
        Err(error) => return *error,
    };
    let Some(move_id) = move_id.filter(|id| is_term_id(id)) else {
        return refuse(400, "a move is named by 32 hex digits in move");
    };
    // Claim an unowned shell before the first await.  A second request can
    // therefore never observe "no move" and start a competing stop.  A move
    // whose page was lost may be replaced only after the pane says an agent
    // has been started again; the final compare-and-swap below protects that
    // decision from a concurrent finish/undo.
    let previous = {
        let mut moving = lock(&t.moving);
        match moving.get(&term).cloned() {
            Some(previous) => Some(previous),
            None => {
                moving.insert(
                    term.clone(),
                    MoveRecord {
                        stage: MoveStage::Stopping,
                        move_id: move_id.clone(),
                        out: None,
                    },
                );
                None
            }
        }
    };
    if let Some(previous) = previous {
        let pane = MovePane {
            terms: t.clone(),
            base: shell.tmux.clone(),
            term: term.clone(),
        };
        if matches!(
            previous.stage,
            MoveStage::Stopping | MoveStage::Finishing | MoveStage::Undoing
        ) {
            return refuse(409, "that shell is already moving");
        }
        let there = pane.agent().await;
        if matches!(there, PaneAgent::Shell | PaneAgent::Unread) {
            return refuse(409, "that shell is already moving");
        }
        let claimed = {
            let mut moving = lock(&t.moving);
            if moving
                .get(&term)
                .is_some_and(|record| record.move_id == previous.move_id)
            {
                moving.insert(
                    term.clone(),
                    MoveRecord {
                        stage: MoveStage::Stopping,
                        move_id: move_id.clone(),
                        out: None,
                    },
                );
                true
            } else {
                false
            }
        };
        if !claimed {
            return refuse(409, "that shell is already moving");
        }
    }
    let (mut move_out, self_name) =
        match stop_for_move(&s, &t, &move_id, &term, &shell, &body).await {
            Ok(out) => out,
            Err(error) => {
                let mut moving = lock(&t.moving);
                if moving
                    .get(&term)
                    .is_some_and(|record| record.move_id == move_id)
                {
                    moving.remove(&term);
                }
                return *error;
            }
        };
    let stopped = {
        let mut moving = lock(&t.moving);
        if moving
            .get(&term)
            .is_some_and(|record| record.move_id == move_id && record.stage == MoveStage::Stopping)
        {
            moving.insert(
                term.clone(),
                MoveRecord {
                    stage: MoveStage::Stopped,
                    move_id: move_id.clone(),
                    out: Some(serde_json::to_value(&move_out).unwrap_or(Value::Null)),
                },
            );
            true
        } else {
            false
        }
    };
    if !stopped {
        return refuse(409, CALLED_OFF);
    }
    let result = {
        let _peer = s.peer_hub.turn().await;
        let head = trim(
            &canopy_core::exec::git(&move_out.path, &["rev-parse", "HEAD"])
                .await
                .stdout,
        );
        move_out.head = head.clone();
        if has_work(&move_out.path).await.unwrap_or(true) {
            let Some(snapshot) = snapshot_wip(&move_out.path, &self_name, false)
                .await
                .ok()
                .flatten()
            else {
                return refuse(500, "the snapshot was not written; resume here to carry on");
            };
            if snapshot.branch != move_out.branch {
                return refuse(500, "the snapshot was not written; resume here to carry on");
            }
            let ref_name = format!("refs/wip/{}", move_out.branch);
            let wip =
                canopy_core::exec::git(&move_out.path, &["rev-parse", "-q", "--verify", &ref_name])
                    .await;
            if wip.code != 0 {
                return refuse(500, "the snapshot was not written; resume here to carry on");
            }
            let wip_hash = trim(&wip.stdout);
            let parent = canopy_core::exec::git(
                &move_out.path,
                &["rev-parse", "-q", "--verify", &format!("{wip_hash}^")],
            )
            .await;
            if parent.code != 0 || trim(&parent.stdout) != head {
                return refuse(500, "the snapshot was not written; resume here to carry on");
            }
            move_out.wip = Some(wip_hash);
        }
        move_out
    };
    let saved = {
        let mut moving = lock(&t.moving);
        if moving
            .get(&term)
            .is_some_and(|record| record.move_id == move_id && record.stage == MoveStage::Stopped)
        {
            moving.insert(
                term.clone(),
                MoveRecord {
                    stage: MoveStage::Saved,
                    move_id: move_id.clone(),
                    out: Some(serde_json::to_value(&result).unwrap_or(Value::Null)),
                },
            );
            true
        } else {
            false
        }
    };
    if !saved {
        return refuse(409, CALLED_OFF);
    }
    Json(result).into_response()
}

/// `GET /api/terms/move/transcript`.
pub(crate) async fn transcript(
    State(_s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
) -> Response {
    let term = query(&uri, "term").unwrap_or_default();
    let record = match own_move(&t, &term, query(&uri, "move").as_deref()) {
        Ok(record) => record,
        Err(error) => return *error,
    };
    let Some(record) = record else {
        return refuse(409, "stop the agent first (move/out)");
    };
    if record.stage == MoveStage::Stopped {
        return refuse(409, NOT_SAVED);
    }
    let Some(value) = record.out else {
        return refuse(409, "stop the agent first (move/out)");
    };
    let Ok(out) = serde_json::from_value::<MoveOut>(value) else {
        return refuse(409, "stop the agent first (move/out)");
    };
    if out.session != query(&uri, "session").unwrap_or_default() {
        return refuse(409, "stop the agent first (move/out)");
    }
    let Some(found) = transcript_for(&t, &out.harness, &out.path, &out.session).await else {
        return refuse(404, "the transcript is gone");
    };
    let bytes = match tokio::fs::read(&found.file).await {
        Ok(bytes) => bytes,
        Err(_) => return refuse(404, "the transcript is gone"),
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| refuse(500, "could not read transcript"))
}

async fn pane_guard(
    s: &crate::app::AppState,
    t: &Arc<Terms>,
    base: &[String],
    term: &str,
    path: &str,
    exclude: &str,
) -> MoveResult<()> {
    let pane = MovePane {
        terms: t.clone(),
        base: base.to_vec(),
        term: term.to_string(),
    };
    match pane.agent().await {
        PaneAgent::Unread => Err(move_error(refuse(
            409,
            "tmux would not say what runs in that shell; nothing was reset",
        ))),
        PaneAgent::Harness(_) => Err(move_error(refuse(
            409,
            "an agent runs in that shell again; nothing was reset",
        ))),
        PaneAgent::Shell => {
            if other_agent_at(s, t, base, exclude, path).await.is_some() {
                return Err(move_error(refuse(
                    409,
                    "an agent runs in another shell at this repo; nothing was reset",
                )));
            }
            Ok(())
        }
    }
}

/// `POST /api/terms/move/finish`.
pub(crate) async fn finish(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
) -> Response {
    let term = query(&uri, "term").unwrap_or_default();
    let record = match own_move(&t, &term, query(&uri, "move").as_deref()) {
        Ok(record) => record,
        Err(error) => return *error,
    };
    let Some(record) = record else {
        return refuse(409, "that shell is not moving");
    };
    if record.stage == MoveStage::Stopping {
        return refuse(409, "the agent in that shell is still stopping");
    }
    if record.stage == MoveStage::Stopped {
        return refuse(409, NOT_SAVED);
    }
    if matches!(record.stage, MoveStage::Finishing | MoveStage::Undoing) {
        return refuse(409, CALLED_OFF);
    }
    let Some(value) = record.out.clone() else {
        return refuse(409, NOT_SAVED);
    };
    let Ok(out) = serde_json::from_value::<MoveOut>(value) else {
        return refuse(409, NOT_SAVED);
    };
    let shell = match move_shell(&s, &t, &term).await {
        Ok(shell) => shell,
        Err(error) => {
            // `endTerm` drops a move record when its shell has gone.  A race
            // can reach here just after that drop; there is then nothing to
            // finish rather than a second destructive action.
            remove_move_if(&t, &term, &out.move_id);
            return *error;
        }
    };
    if let Err(error) = pane_guard(&s, &t, &shell.tmux, &term, &out.path, &term).await {
        return *error;
    }
    let mut reset = "none";
    if let Some(wip) = out.wip.as_deref() {
        let _peer = s.peer_hub.turn().await;
        if !record_is(&t, &term, &out.move_id, MoveStage::Saved) {
            return refuse(409, CALLED_OFF);
        }
        if let Err(error) = pane_guard(&s, &t, &shell.tmux, &term, &out.path, &term).await {
            return *error;
        }
        let finishing = {
            let mut moving = lock(&t.moving);
            if moving.get(&term).is_some_and(|record| {
                record.move_id == out.move_id && record.stage == MoveStage::Saved
            }) {
                moving.insert(
                    term.clone(),
                    MoveRecord {
                        stage: MoveStage::Finishing,
                        move_id: out.move_id.clone(),
                        out: Some(serde_json::to_value(&out).unwrap_or(Value::Null)),
                    },
                );
                true
            } else {
                false
            }
        };
        if !finishing {
            return refuse(409, CALLED_OFF);
        }
        match reset_tree(&out.path, wip, &out.session).await {
            Ok(ResetDone::Reset) => reset = "reset",
            Ok(ResetDone::Clean) => reset = "clean",
            Err(error) => {
                let mut moving = lock(&t.moving);
                if moving.get(&term).is_some_and(|record| {
                    record.move_id == out.move_id && record.stage == MoveStage::Finishing
                }) {
                    moving.insert(
                        term.clone(),
                        MoveRecord {
                            stage: MoveStage::Saved,
                            move_id: out.move_id.clone(),
                            out: Some(serde_json::to_value(&out).unwrap_or(Value::Null)),
                        },
                    );
                }
                return refuse(409, &error);
            }
        }
    } else {
        let finishing = {
            let mut moving = lock(&t.moving);
            if moving.get(&term).is_some_and(|record| {
                record.move_id == out.move_id && record.stage == MoveStage::Saved
            }) {
                moving.insert(
                    term.clone(),
                    MoveRecord {
                        stage: MoveStage::Finishing,
                        move_id: out.move_id.clone(),
                        out: Some(serde_json::to_value(&out).unwrap_or(Value::Null)),
                    },
                );
                true
            } else {
                false
            }
        };
        if !finishing {
            return refuse(409, CALLED_OFF);
        }
    }
    let repo_id = lock(&t.live)
        .get(&term)
        .map(|live| live.info.repo_id.clone());
    let _ = t.end_term(&s, &term).await;
    remove_move_if(&t, &term, &out.move_id);
    if let Some(repo_id) = repo_id {
        let _ = crate::runs::fresh_status(&s, &repo_id).await;
    }
    Json(json!({ "ok": true, "reset": reset })).into_response()
}

/// `POST /api/terms/move/undo`.
pub(crate) async fn undo(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
) -> Response {
    let term = query(&uri, "term").unwrap_or_default();
    let record = match own_move(&t, &term, query(&uri, "move").as_deref()) {
        Ok(record) => record,
        Err(error) => return *error,
    };
    let Some(record) = record else {
        return Json(json!({ "ok": true, "resumed": false })).into_response();
    };
    if record.stage == MoveStage::Stopping {
        return Json(json!({ "ok": true, "resumed": false })).into_response();
    }
    if matches!(record.stage, MoveStage::Finishing | MoveStage::Undoing) {
        return Json(json!({ "ok": true, "resumed": false })).into_response();
    }
    let prior_stage = record.stage;
    let Some(value) = record.out.clone() else {
        remove_move_if(&t, &term, &record.move_id);
        return Json(json!({ "ok": true, "resumed": false })).into_response();
    };
    let Ok(out) = serde_json::from_value::<MoveOut>(value) else {
        remove_move_if(&t, &term, &record.move_id);
        return Json(json!({ "ok": true, "resumed": false })).into_response();
    };
    let shell = match move_shell(&s, &t, &term).await {
        Ok(shell) => shell,
        Err(_) => {
            remove_move_if(&t, &term, &out.move_id);
            return Json(json!({ "ok": true, "resumed": false })).into_response();
        }
    };
    let pane = MovePane {
        terms: t.clone(),
        base: shell.tmux.clone(),
        term: term.clone(),
    };
    match pane.agent().await {
        PaneAgent::Unread => return refuse(502, "tmux did not answer; nothing was typed"),
        PaneAgent::Harness(_) => {
            remove_move_if(&t, &term, &out.move_id);
            return Json(json!({ "ok": true, "resumed": false })).into_response();
        }
        PaneAgent::Shell => {}
    }
    let undoing = {
        let mut moving = lock(&t.moving);
        if moving.get(&term).is_some_and(|record| {
            record.move_id == out.move_id
                && matches!(record.stage, MoveStage::Stopped | MoveStage::Saved)
        }) {
            moving.insert(
                term.clone(),
                MoveRecord {
                    stage: MoveStage::Undoing,
                    move_id: out.move_id.clone(),
                    out: Some(serde_json::to_value(&out).unwrap_or(Value::Null)),
                },
            );
            true
        } else {
            false
        }
    };
    if !undoing {
        return refuse(409, CALLED_OFF);
    }
    let restore = || {
        let mut moving = lock(&t.moving);
        if moving.get(&term).is_some_and(|record| {
            record.move_id == out.move_id && record.stage == MoveStage::Undoing
        }) {
            moving.insert(
                term.clone(),
                MoveRecord {
                    stage: prior_stage,
                    move_id: out.move_id.clone(),
                    out: Some(serde_json::to_value(&out).unwrap_or(Value::Null)),
                },
            );
        }
    };
    let raw = match (s.config)() {
        Ok(config) => config.raw,
        Err(error) => {
            restore();
            return refuse(500, &error);
        }
    };
    let settings = resolve_agent(
        &Routing::from_config(&raw),
        &shell.repo.path,
        "shell",
        Some(&LaunchPick::Harness(out.harness.clone())),
        None,
    )
    .settings;
    let env = t
        .line_env(&s, &shell.repo.id, &shell.repo.path, &term)
        .await;
    let line = resume_line(&out.harness, &out.session, Some(&settings), &env);
    let sent = t
        .run(&tmux_send_line_args(&shell.tmux, &term, &line), 10_000)
        .await;
    if sent.code != 0 {
        restore();
        return refuse(502, "tmux did not answer; nothing was typed");
    }
    remove_move_if(&t, &term, &out.move_id);
    Json(json!({ "ok": true, "resumed": true })).into_response()
}

/// `POST /api/repos/resume` (the target's standalone resume route).
pub(crate) async fn resume(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let id = query(&uri, "id").unwrap_or_default();
    let repo = match repo_for(&s, &id).await {
        Ok(repo) => repo,
        Err(error) => return *error,
    };
    let value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(_) => return refuse(500, "Failed to parse JSON"),
    };
    let Some(obj) = value.as_object() else {
        return refuse(400, "a shell is named by 32 hex digits in term");
    };
    let Some(term) = obj
        .get("term")
        .and_then(Value::as_str)
        .filter(|v| is_term_id(v))
    else {
        return refuse(400, "a shell is named by 32 hex digits in term");
    };
    let Some(session) = obj
        .get("session")
        .and_then(Value::as_str)
        .filter(|v| is_session_id(v))
    else {
        return refuse(400, "session must be a session id");
    };
    let harness = obj
        .get("harness")
        .and_then(Value::as_str)
        .unwrap_or("claude");
    if !is_harness(harness) {
        return refuse(400, "unknown harness");
    }
    if is_seed_path(&s.root, &repo.path) {
        return refuse(400, SEED_AGENT_REFUSAL);
    }
    match resume_term(
        &s,
        &t,
        &repo,
        ResumeSpec {
            term,
            place: term_place(obj.get("place").and_then(Value::as_str)),
            session,
            harness,
            size: term_size_json(obj.get("cols"), obj.get("rows")),
        },
    )
    .await
    {
        Ok(info) => (StatusCode::CREATED, Json(info)).into_response(),
        Err(error) => *error,
    }
}

/// `POST /api/repos/movecheck`.
pub(crate) async fn movecheck(
    State(s): State<Arc<crate::app::AppState>>,
    uri: Uri,
    body: Bytes,
) -> Response {
    let id = query(&uri, "id").unwrap_or_default();
    let repo = match repo_for(&s, &id).await {
        Ok(repo) => repo,
        Err(error) => return *error,
    };
    if !peerable(&s, &repo) {
        return refuse(400, "a move covers local repos under the launch root");
    }
    if is_seed_path(&s.root, &repo.path) {
        return refuse(400, SEED_AGENT_REFUSAL);
    }
    let value = match crate::routes::object_body(&body) {
        Ok(map) => Value::Object(map),
        Err(_) => {
            return refuse(
                400,
                "from, branch, head, transcriptBytes, session and harness are required",
            );
        }
    };
    let Some(branch) = text(&value, "branch") else {
        return refuse(
            400,
            "from, branch, head, transcriptBytes, session and harness are required",
        );
    };
    let Some(head) = text(&value, "head") else {
        return refuse(
            400,
            "from, branch, head, transcriptBytes, session and harness are required",
        );
    };
    let Some(bytes) = value.get("transcriptBytes").and_then(Value::as_f64) else {
        return refuse(
            400,
            "from, branch, head, transcriptBytes, session and harness are required",
        );
    };
    let Some(session) = text(&value, "session").filter(|v| is_session_id(v)) else {
        return refuse(
            400,
            "from, branch, head, transcriptBytes, session and harness are required",
        );
    };
    let Some(harness) = text(&value, "harness").filter(|v| is_harness(v)) else {
        return refuse(
            400,
            "from, branch, head, transcriptBytes, session and harness are required",
        );
    };
    if bytes > MOVE_MAX as f64 {
        return refuse(413, "the transcript is over 64 MB");
    }
    let settings = match move_settings(&s) {
        Ok(settings) => settings,
        Err(error) => return *error,
    };
    let peer = match move_peer(&settings, text(&value, "from").unwrap_or_default()) {
        Ok(peer) => peer,
        Err(error) => return *error,
    };
    if let Some(run) = s.runs.runner.active_for(&repo.id) {
        return refuse(409, &busy_with(&repo.name, &run.verb));
    }
    if s.flows.flows.active_for(&repo.id).is_some() {
        return refuse(409, "a workflow is running here");
    }
    let existing = canopy_core::sessions::has_agent_session(harness, &repo.path, session).await;
    if settings.sync == "dry" {
        return Json(MoveCheck {
            ok: false,
            reason: MOVE_DRY.into(),
            path: repo.path,
            existing,
        })
        .into_response();
    }
    match harness_reason(&s, harness, &repo.path) {
        Ok(Some(reason)) => {
            return Json(MoveCheck {
                ok: false,
                reason,
                path: repo.path,
                existing,
            })
            .into_response();
        }
        Ok(None) => {}
        Err(error) => return *error,
    }
    let _peer = s.peer_hub.turn().await;
    let fetched = peer_serialized_fetch(&s, &repo, &settings, &peer).await;
    let reason = match fetch_refusal(fetched, &peer.name, &repo.name, branch) {
        Some(reason) => Some(reason),
        None => move_blocker(&repo.path, &repo.name, &peer.name, branch, head).await,
    };
    if let Some(reason) = reason {
        return Json(MoveCheck {
            ok: false,
            reason,
            path: repo.path,
            existing,
        })
        .into_response();
    }
    Json(MoveCheck {
        ok: true,
        reason: String::new(),
        path: repo.path,
        existing,
    })
    .into_response()
}

/// `POST /api/repos/movein`.
pub(crate) async fn movein(
    State(s): State<Arc<crate::app::AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
    request: Request,
) -> Response {
    let id = query(&uri, "id").unwrap_or_default();
    let repo = match repo_for(&s, &id).await {
        Ok(repo) => repo,
        Err(error) => return *error,
    };
    if !peerable(&s, &repo) {
        return refuse(400, "a move covers local repos under the launch root");
    }
    if is_seed_path(&s.root, &repo.path) {
        return refuse(400, SEED_AGENT_REFUSAL);
    }
    let (parts, body) = request.into_parts();
    let Some(form_bytes) =
        crate::body::body_up_to(&parts.headers, body, MOVE_MAX + 1024 * 1024).await
    else {
        return refuse(413, "the transcript is over 64 MB");
    };
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let form = match crate::goalform::parse(content_type, &form_bytes) {
        Ok(form) => form,
        Err(crate::goalform::FormError::Unreadable) => {
            return refuse(400, "meta and transcript are required");
        }
        Err(crate::goalform::FormError::TwoTypes) => {
            return refuse(400, "meta and transcript are required");
        }
    };
    let meta_raw = match form.get("meta") {
        Some(crate::goalform::Part::Text(value)) => Some(value.clone()),
        _ => None,
    };
    let transcript = match form.get("transcript") {
        Some(crate::goalform::Part::File { data, .. }) => Some(data.clone()),
        _ => None,
    };
    let (Some(meta_raw), Some(transcript)) = (meta_raw, transcript) else {
        return refuse(400, "meta and transcript are required");
    };
    if transcript.len() > MOVE_MAX {
        return refuse(413, "the transcript is over 64 MB");
    }
    let parsed = match serde_json::from_str::<Value>(&meta_raw) {
        Ok(value) => value,
        Err(_) => return refuse(400, "malformed meta"),
    };
    let meta = match parse_move_meta(&parsed) {
        Ok(meta) => meta,
        Err(error) => return refuse(400, error),
    };
    let started = {
        let live = lock(&t.live);
        live.get(&meta.term)
            .map(|live| (live.info.clone(), live.ending()))
    };
    if let Some((info, ending)) = started
        && info.repo_id == repo.id
        && !ending
    {
        return (StatusCode::CREATED, Json(info)).into_response();
    }
    if t.kept_now(&s).await.iter().any(|kept| kept.id == meta.term) {
        return refuse(409, "that shell name is taken");
    }
    let load_lock = {
        let mut loads = t.move_loads.lock().await;
        // Entries retain only the per-name mutex.  Once its last request has
        // dropped the Arc, prune it before admitting a new load; concurrent
        // retries keep a second strong reference and therefore stay joined.
        loads.retain(|_, lock| Arc::strong_count(lock) > 1);
        loads
            .entry(meta.term.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _load_guard = load_lock.lock().await;
    let started = {
        let live = lock(&t.live);
        live.get(&meta.term)
            .map(|live| (live.info.clone(), live.ending()))
    };
    if let Some((info, ending)) = started {
        if info.repo_id == repo.id && !ending {
            return (StatusCode::CREATED, Json(info)).into_response();
        }
        return refuse(409, "that shell name is taken");
    }
    if let Some(base) = t.tmux.as_deref()
        && t.has_session(base, &meta.term).await
    {
        return refuse(409, "that shell name is taken");
    }
    if let Err(error) = need_harness(&s, &meta.harness, &repo.path).await {
        return *error;
    }
    let settings = match move_settings(&s) {
        Ok(settings) => settings,
        Err(error) => return *error,
    };
    let peer = match move_peer(&settings, &meta.from) {
        Ok(peer) => peer,
        Err(error) => return *error,
    };
    if settings.sync == "dry" {
        return refuse(409, MOVE_DRY);
    }
    if let Some(run) = s.runs.runner.active_for(&repo.id) {
        return refuse(409, &busy_with(&repo.name, &run.verb));
    }
    if s.flows.flows.active_for(&repo.id).is_some() {
        return refuse(409, "a workflow is running here");
    }
    let text = String::from_utf8_lossy(&transcript).into_owned();
    let moved = match rewrite_transcript(&text, &meta.path, &repo.path) {
        Ok(text) => text,
        Err(error) => return refuse(error.status, &error.message),
    };
    let place = PlaceTranscript {
        harness: meta.harness.clone(),
        session: meta.session.clone(),
        text: moved,
        name: meta.name.clone(),
        to: repo.path.clone(),
        homes: PlaceHomes {
            claude: Some(claude_home_in(&t.env)),
            codex: Some(codex_home_in(&t.env)),
        },
    };
    let _peer = s.peer_hub.turn().await;
    match transcript_conflict(&place).await {
        Ok(Some(reason)) => return refuse(409, &reason),
        Err(error) => return place_error(error),
        Ok(None) => {}
    }
    let already = landed(&repo, &meta.wip).await;
    if !already {
        let fetched = fetch_peer(
            &repo.path,
            &repo.id,
            &peer,
            &[(
                "GIT_SSH_COMMAND".to_string(),
                canopy_core::peersync::git_ssh_command(&s.config_dir),
            )],
        )
        .await;
        let reason = match fetch_refusal(fetched, &peer.name, &repo.name, &meta.branch) {
            Some(reason) => Some(reason),
            None => {
                move_blocker(&repo.path, &repo.name, &peer.name, &meta.branch, &meta.head).await
            }
        };
        if let Some(reason) = reason {
            return refuse(409, &reason);
        }
    }
    if let Some(wip) = meta.wip.as_deref().filter(|_| !already) {
        let actual = canopy_core::exec::git(
            &repo.path,
            &[
                "rev-parse",
                "-q",
                "--verify",
                &format!("refs/peer-wip/{}/{}", peer.name, meta.branch),
            ],
        )
        .await;
        if actual.code == 0 && trim(&actual.stdout) != wip {
            return refuse(
                409,
                &format!("{}'s snapshot is not the one this move named", peer.name),
            );
        }
        if actual.code != 0 {
            return refuse(
                409,
                &format!("{}'s snapshot is not the one this move named", peer.name),
            );
        }
        match take_wip(&repo.path, &peer.name, &meta.branch).await {
            Ok(take) if take.how == TakeHow::Branch => {
                return refuse(
                    409,
                    &format!(
                        "the work landed on branch {} instead of the tree; take it from there",
                        take.branch.unwrap_or_else(|| "?".into())
                    ),
                );
            }
            Ok(_) => {}
            Err(error) => return refuse(409, &error),
        }
    }
    if let Err(error) = place_transcript(&place).await {
        return place_error(error);
    }
    let info = match resume_term(
        &s,
        &t,
        &repo,
        ResumeSpec {
            term: &meta.term,
            place: meta.place,
            session: &meta.session,
            harness: &meta.harness,
            size: meta.size,
        },
    )
    .await
    {
        Ok(info) => info,
        Err(error) => return *error,
    };
    let _ = crate::runs::fresh_status(&s, &repo.id).await;
    Json(info).with_status_created()
}

fn place_error(error: PlaceError) -> Response {
    match error {
        PlaceError::Move(error) => refuse(error.status, &error.message),
        PlaceError::Io(error) => refuse(409, &error.to_string()),
    }
}

trait CreatedJson {
    fn with_status_created(self) -> Response;
}

impl<T: Serialize> CreatedJson for Json<T> {
    fn with_status_created(self) -> Response {
        (StatusCode::CREATED, self).into_response()
    }
}
