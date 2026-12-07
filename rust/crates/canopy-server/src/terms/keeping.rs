//! What a shell leaves behind (the server half of src/core/keep.ts): the
//! pass that writes every held shell's screen and history under
//! `<config>/shells/` while `keepShells` is on, the list of records offered
//! for a restore, the sweep's end of a shell, which keeps it whatever the
//! switch says, and the restore that starts a kept shell again under its
//! own name with what it had ahead of it.
//!
//! When a broker is set, a record's optional `session` comes from the live
//! registry card for its terminal and harness. A missing or stale card does
//! not prevent the shell from being kept; it only leaves that field absent.

use super::{
    Json, Live, SEED_AGENT_REFUSAL, TYPE_BEAT, TermInfo, Terms, body_null, lock, pane_agent, q,
    query, refuse,
};
use crate::app::AppState;
use axum::extract::{Extension, State};
use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use canopy_core::health::ProbeResult;
use canopy_core::host::parse_locator;
use canopy_core::jsdate::locale_string;
use canopy_core::keep::{
    KEEP_BYTES, KEEP_DAYS, KEEP_LINES, KeptShell, card_session, clip, continue_line, count_lines,
    expired_shells, forget_kept, list_kept, lost_shells, read_kept_history, replay_command,
    replay_file, restored_banner, resume_line, write_kept,
};
use canopy_core::route::{LaunchPick, Routing, resolve_agent};
use canopy_core::scan::is_seed_path;
use canopy_core::store::{flag, with_config_at};
use canopy_core::term::{TermSize, shell_args, shell_handle, term_size_json};
use canopy_core::tmux::{HISTORY_LINES, TmuxMeta, send_line_args, snapshot_args};
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

/// How the sweep's end of a shell went (`SweepEnd`): kept and ended; typed
/// into while it was being kept, so left running; or not kept (none held,
/// ending already, or the record could not be written), so left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SweepEnd {
    Ended,
    InUse,
    Unkept,
}

impl Terms {
    /// What the sweep's planner reads about each shell (`sweepFacts`). None
    /// when there is no tmux, or tmux did not answer or holds no session:
    /// the shells cannot be read then, and a shell that cannot be read is
    /// never idle. The live map is snapshotted before any tmux read, since a
    /// shell can end while one is in flight.
    pub(crate) async fn sweep_shells(&self, s: &AppState) -> Option<Vec<Value>> {
        use canopy_core::agentstatus::{AgentState, is_live_agent};
        let base = self.tmux.clone()?;
        let seen = canopy_core::tmux::list_activity(&base).await.ok()?;
        if seen.is_empty() {
            return None;
        }
        let entries: Vec<(TermInfo, Option<i64>)> = lock(&self.live)
            .values()
            .filter(|live| !live.info.ranger && !live.ending())
            .map(|live| (live.info.clone(), live.last_input))
            .collect();
        let moving: std::collections::HashSet<String> =
            lock(&self.moving).keys().cloned().collect();
        let cards = s.registry.list();
        let mut out = Vec::with_capacity(entries.len());
        for (info, last_input) in entries {
            // tmux keys activity by session name; a shell it does not hold
            // (ended, or a plain pty's) has nothing to close
            let Some(&last_output) = seen.get(&canopy_core::tmux::session_name(&info.id)) else {
                continue;
            };
            let task = info.task.is_some() || s.tasks.lock().await.knows(&info.id);
            let mut item = match serde_json::to_value(&info) {
                Ok(value) => value,
                Err(_) => json!({
                    "id": info.id.clone(),
                    "repoId": info.repo_id.clone(),
                    "path": info.path.clone(),
                    "place": info.place.clone(),
                    "startedAt": info.started_at
                }),
            };
            item["lastOutput"] = json!(last_output);
            if let Some(last_input) = last_input {
                item["lastInput"] = json!(last_input);
            }
            if task {
                item["task"] = json!(true);
            }
            if moving.contains(&info.id) {
                item["moving"] = json!(true);
            }
            // the first live card naming this shell on this backend; an
            // ended card says nothing, and a lost one still counts, the
            // safe side
            let card = cards.iter().find(|card| {
                card.where_.canopy.as_ref().is_some_and(|at| {
                    at.term.as_deref() == Some(info.id.as_str()) && at.backend == s.backend_name
                }) && (is_live_agent(card.state) || card.state == AgentState::Lost)
            });
            if let Some(card) = card {
                item["agent"] = json!({"state": card.state.as_str(), "session": card.session});
            } else if task {
                item["agent"] = Value::Null;
            } else {
                // No card names it (no broker, or the registry has not
                // listed yet): an agent the pane shows counts as waiting,
                // which keeps it. Any other pane's command goes to the
                // planner, and a pane tmux will not describe is left out.
                let Some(pane) = self.pane_info(&base, &info.id).await else {
                    continue;
                };
                if pane_agent(&pane).await.is_some() {
                    item["agent"] = json!({"state": "waiting", "session": null});
                } else {
                    item["agent"] = Value::Null;
                    item["command"] = json!(pane.command);
                }
            }
            out.push(item);
        }
        Some(out)
    }

    /// Waits out a pass that is running (`await state.keeping`).
    pub(super) async fn kept_settled(&self) {
        drop(self.keeping.lock().await);
    }

    /// Writes out what one shell has on its screen and in its history
    /// (`keepOne`); true once the record is on disk. Whatever `keepShells`
    /// says: a pass checks the switch, and the sweep's end keeps a shell
    /// with the switch off. `swept` marks the record as the sweep's, which
    /// is the one caller that has already set `ending`.
    async fn keep_one(
        &self,
        s: &AppState,
        base: &[String],
        id: &str,
        held: &Arc<AtomicBool>,
        swept: bool,
    ) -> bool {
        let own = |l: &&Live| Arc::ptr_eq(&l.ending, held);
        let Some(info) = lock(&self.live)
            .get(id)
            .filter(|l| !l.info.ranger)
            .filter(own)
            .map(|l| l.info.clone())
        else {
            return false;
        };
        let argv = snapshot_args(base, id, HISTORY_LINES);
        let (text, pane) = tokio::join!(self.run(&argv, 10_000), self.pane_info(base, id));
        // tmux would not say: the session or its whole server is gone, and
        // the record the last good pass wrote is what a restore wants
        let (true, Some(pane)) = (text.code == 0, pane) else {
            return false;
        };
        // ended while this pass was on it: the end forgets the record, and
        // writing it now would put it back on offer
        let still = lock(&self.live)
            .get(id)
            .filter(own)
            .is_some_and(|l| swept || !l.ending());
        if !still {
            return false;
        }
        let history = clip(&text.stdout, KEEP_LINES, KEEP_BYTES);
        let agent = pane_agent(&pane).await;
        let cards: Vec<Value> = s
            .registry
            .list()
            .into_iter()
            .filter_map(|card| serde_json::to_value(card).ok())
            .collect();
        let session = card_session(&cards, id, agent);
        let mut rec = json!({
            "id": info.id,
            "repoId": info.repo_id,
            "path": info.path,
            "place": info.place,
            "startedAt": info.started_at,
            "savedAt": now_ms(),
            "lines": count_lines(&history),
            "agent": agent,
        });
        if let Some(label) = &info.label {
            rec["label"] = json!(label);
        }
        if let Some(session) = session {
            rec["session"] = json!(session);
        }
        if swept {
            rec["swept"] = json!(true);
        }
        write_kept(&s.config_dir, &rec, &history).is_ok()
    }

    /// Writes out what every shell the server holds has on its screen and in
    /// its history (`snapshotShells`); tasks are not shells.
    async fn snapshot_shells(&self, s: &AppState, base: &[String]) {
        let mut shells: Vec<(u64, String, Arc<AtomicBool>)> = lock(&self.live)
            .values()
            .filter(|l| !l.info.ranger && l.info.task.is_none())
            .map(|l| (l.order, l.info.id.clone(), l.ending.clone()))
            .collect();
        shells.sort_by_key(|(order, _, _)| *order);
        for (_, id, held) in shells {
            self.keep_one(s, base, &id, &held, false).await;
        }
    }

    /// The records on disk, minus the ones past the retention window, which
    /// are deleted, and the ones a live session answers for: what is left is
    /// offered to restore (`refreshKept`). Broadcast when the list changed.
    pub(crate) async fn refresh_kept(&self, s: &AppState) -> Vec<KeptShell> {
        let all = list_kept(&s.config_dir);
        let gone = expired_shells(&all, now_ms() as f64, KEEP_DAYS);
        for id in &gone {
            forget_kept(&s.config_dir, id);
        }
        let left: Vec<KeptShell> = all.into_iter().filter(|k| !gone.contains(&k.id)).collect();
        let kept = lost_shells(&left, &self.live_ids());
        let same = {
            let mut was = lock(&self.kept);
            // the list starts empty, as `state.kept` does
            let prev = was.as_deref().unwrap_or(&[]);
            let same = prev.len() == kept.len()
                && prev
                    .iter()
                    .zip(&kept)
                    .all(|(a, b)| a.id == b.id && a.saved_at == b.saved_at);
            *was = Some(kept.clone());
            same
        };
        if !same {
            let list: Vec<&Value> = kept.iter().map(|k| &k.json).collect();
            let _ = s
                .events
                .send(json!({ "type": "kept", "kept": list }).to_string());
        }
        kept
    }

    /// The records on offer as the last refresh left them (`state.kept`),
    /// read once first where no refresh has run yet, as the Bun server
    /// reads them at its start.
    pub(super) async fn kept_now(&self, s: &AppState) -> Vec<KeptShell> {
        if let Some(kept) = lock(&self.kept).clone() {
            return kept;
        }
        self.refresh_kept(s).await
    }

    /// One snapshot pass and the refresh behind it, never two at once
    /// (`keepPass`), and what it reports as the `canopy:keep` check.
    pub(crate) async fn keep_pass(&self, s: &AppState) {
        let Ok(_pass) = self.keeping.try_lock() else {
            // one is running, and this call is that pass
            return self.kept_settled().await;
        };
        let r = match (s.config)() {
            Err(e) => ProbeResult::Down {
                why: e,
                detail: None,
            },
            Ok(cfg) => {
                let on = flag(&cfg.raw, "keepShells", false);
                if on && let Some(base) = &self.tmux {
                    self.snapshot_shells(s, base).await;
                }
                self.refresh_kept(s).await;
                if on {
                    ProbeResult::Ok { detail: None }
                } else {
                    ProbeResult::off()
                }
            }
        };
        if let Some(h) = s.health.get() {
            crate::selfcheck::pass_report(&h.hub, "canopy:keep", "kept shells", r);
        }
    }

    /// The sweep's end of a shell (`sweepShell`, and `endTerm` with `keep`).
    /// `seen` is the last keystroke the sweep's plan saw for it: a keystroke
    /// after it is someone back at the shell. With no plan, only a keystroke
    /// from this call on counts.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn sweep_shell(&self, s: &AppState, id: &str, seen: Option<i64>) -> SweepEnd {
        let Some(base) = self.tmux.clone() else {
            return SweepEnd::Unkept;
        };
        // a keystroke in the plan's own window: in use, and nothing to keep
        let typed_after = seen.unwrap_or_else(|| now_ms() - 1);
        let (held, done) = {
            let mut live = lock(&self.live);
            // ending already, under some other end that forgets the record
            let Some(l) = live.get_mut(id).filter(|l| !l.info.ranger && !l.ending()) else {
                return SweepEnd::Unkept;
            };
            if l.last_input.unwrap_or(0) > typed_after {
                return SweepEnd::InUse;
            }
            // ending from here on, so a pass that comes to it now leaves it alone
            l.ending.store(true, Ordering::SeqCst);
            let (done, wait) = watch::channel(None);
            l.keep_end = Some(wait);
            (l.ending.clone(), done)
        };
        let how = self.keep_end(s, &base, id, &held, typed_after).await;
        done.send_replace(Some(how));
        how
    }

    /// The sweep's end of a shell whose `ending` it has set (`keepEnd`): its
    /// history is written out as a swept record, then the session ends and
    /// the record goes on offer. A keystroke after `typed_after` means
    /// someone is at it: the shell stays and the record goes. When the
    /// record could not be written the shell stays too.
    async fn keep_end(
        &self,
        s: &AppState,
        base: &[String],
        id: &str,
        held: &Arc<AtomicBool>,
        typed_after: i64,
    ) -> SweepEnd {
        // one pass already writing its plain record is waited out, so the
        // swept record is the one that lands
        self.kept_settled().await;
        if !self.keep_one(s, base, id, held, true).await {
            held.store(false, Ordering::SeqCst);
            return SweepEnd::Unkept;
        }
        let own = |l: &&Live| Arc::ptr_eq(&l.ending, held);
        let typed = lock(&self.live)
            .get(id)
            .filter(own)
            .and_then(|l| l.last_input)
            .unwrap_or(0);
        if typed > typed_after {
            held.store(false, Ordering::SeqCst);
            forget_kept(&s.config_dir, id);
            return SweepEnd::InUse;
        }
        // the record is kept on purpose: the client's exit must leave it
        if let Some(l) = lock(&self.live).get(id).filter(own) {
            l.kept.store(true, Ordering::SeqCst);
        }
        self.drop_shell(base, id).await;
        // the record is the point: it goes on offer now, not at the next pass
        self.refresh_kept(s).await;
        self.tell_terms(s);
        SweepEnd::Ended
    }

    /// A shell running again under the name it had, at the same repo, with
    /// what it printed before the machine went down ahead of it and a banner
    /// saying where that came from (`restoreTerm`). The processes that were
    /// in it are gone: the agent that was running is typed in as a line.
    async fn restore_term(
        &self,
        s: &AppState,
        id: &str,
        size: TermSize,
        resume: bool,
    ) -> Result<TermInfo, (u16, String)> {
        let Some(base) = self.tmux.clone() else {
            return Err((
                400,
                "this backend holds shells on plain ptys, which nothing outlives".into(),
            ));
        };
        let Some(rec) = self.kept_now(s).await.into_iter().find(|k| k.id == id) else {
            return Err((404, "no shell kept under that name".into()));
        };
        if lock(&self.live).contains_key(id) || self.has_session(&base, id).await {
            return Err((409, "that shell is running already".into()));
        }
        let text = |k: &str| rec.json.get(k).and_then(Value::as_str).map(String::from);
        let repo_id = text("repoId").unwrap_or_default();
        let path = text("path").unwrap_or_default();
        let place = text("place").unwrap_or_else(|| "strip".into());
        let label = text("label");
        let repo_name = s
            .result
            .read()
            .await
            .repos
            .iter()
            .find(|r| r.id == repo_id)
            .map(|r| r.name.clone());
        let Some(repo_name) = repo_name else {
            return Err((
                400,
                format!("the repo that shell was in is not in the scan: {repo_id}"),
            ));
        };
        // a shell kept in a worktree comes back into it, with the tree's
        // port again
        let tree_env = super::trees::env_at(s, &path)
            .await
            .map_err(|why| (501, why))?;
        // the harness that was running, with the repo's own flags for it
        // when its shell route is that harness; checked before anything is
        // undone
        let mut line = None;
        if let (true, Some(agent)) = (resume, text("agent")) {
            if is_seed_path(&s.root, &path) {
                return Err((400, SEED_AGENT_REFUSAL.into()));
            }
            let raw = (s.config)().map_err(|e| (500, e))?.raw;
            if let Some(why) = crate::flows::harness_refusal(s, &raw, &agent, &path) {
                return Err((400, why));
            }
            let env = self.line_env(s, &repo_id, &path, id).await;
            let settings = resolve_agent(
                &Routing::from_config(&raw),
                &path,
                "shell",
                Some(&LaunchPick::Harness(agent.clone())),
                None,
            )
            .settings;
            // its own conversation when the record names one, else the
            // folder's newest
            line = match text("session") {
                Some(session) => Some(resume_line(&agent, &session, Some(&settings), &env)),
                None => continue_line(Some(&agent), Some(&settings), &env),
            };
        }
        // The replay runs in the pane, ahead of the shell, so what the lost
        // shell had becomes this session's own tmux history. The record goes
        // first and the replay file is written after it, since forgetting a
        // shell takes any replay file with it.
        let history = read_kept_history(&s.config_dir, id);
        forget_kept(&s.config_dir, id);
        let file = replay_file(&s.config_dir, id, &history).map_err(|e| (500, e))?;
        let shell = shell_args(&path, &self.shell);
        let command = match &file {
            Some(file) => {
                replay_command(file, &restored_banner(&locale_string(rec.saved_at)), &shell)
            }
            None => shell,
        };
        let local = parse_locator(&path).host.is_none();
        let handle = (s.gates.chan && local).then(|| shell_handle(&repo_name, id));
        // the shell is its opener's; one started again with nobody asking
        // stays whose it was
        let user = crate::actor::actor()
            .map(|a| a.person)
            .or_else(|| self.book.user_of_term(id));
        let mut env = self.session_env(s, &repo_id, &path, id, user.as_deref());
        env.extend(tree_env);
        let meta = TmuxMeta {
            id: id.to_string(),
            repo_id: repo_id.clone(),
            path: path.clone(),
            place: place.clone(),
            handle: handle.clone(),
            label: label.clone(),
            env,
        };
        if let Err(e) = self.new_session(&base, &meta, size, Some(&command)).await {
            // nothing will read the replay now, and the retention sweep only
            // knows about records
            forget_kept(&s.config_dir, id);
            return Err((500, e));
        }
        let at = now_ms();
        let live = Live::new(TermInfo {
            id: id.to_string(),
            repo_id,
            path,
            place,
            attached: false,
            viewers: vec![],
            started_at: at,
            ranger: false,
            restored_at: Some(at),
            handle,
            task: None,
            label,
            who: None,
        });
        let info = live.info.clone();
        lock(&self.live).insert(id.to_string(), live);
        if let Some(line) = line {
            // the shell has to be up to read it; send-keys is input
            tokio::time::sleep(TYPE_BEAT).await;
            self.run(&send_line_args(&base, id, &line), 10_000).await;
        }
        self.tell_terms(s);
        self.refresh_kept(s).await;
        let devices = s.presence.devices();
        let out = match lock(&self.live).get(id) {
            Some(l) => self.info_of(l, &devices),
            None => info,
        };
        Ok(out)
    }
}

/// `GET /api/terms/kept`: whether shells are kept, and the records offered.
pub(super) async fn kept(
    State(s): State<Arc<AppState>>,
    Extension(t): Extension<Arc<Terms>>,
) -> Response {
    t.ensure_loaded().await;
    if let Err(e) = t.reconcile().await {
        return refuse(500, &e);
    }
    let raw = match (s.config)() {
        Ok(c) => c.raw,
        Err(e) => return refuse(500, &e),
    };
    let kept: Vec<Value> = t
        .refresh_kept(&s)
        .await
        .into_iter()
        .map(|k| k.json)
        .collect();
    Json(json!({ "keeping": flag(&raw, "keepShells", false), "kept": kept })).into_response()
}

/// `DELETE /api/terms/kept?term=`: forgets a record instead of restoring it.
pub(super) async fn forget(
    State(s): State<Arc<AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    uri: Uri,
) -> Response {
    t.ensure_loaded().await;
    let qs = query(&uri);
    let term = q(&qs, "term").unwrap_or("");
    if !t.kept_now(&s).await.iter().any(|k| k.id == term) {
        return refuse(404, "no shell kept under that name");
    }
    forget_kept(&s.config_dir, term);
    t.refresh_kept(&s).await;
    Json(json!({ "ok": true })).into_response()
}

/// `POST /api/terms/restore`: a kept shell started again under its name.
pub(super) async fn restore(
    State(s): State<Arc<AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    body: axum::body::Bytes,
) -> Response {
    t.ensure_loaded().await;
    let b = match crate::runs::json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    if let Some(r) = body_null(&b, "term") {
        return r;
    }
    let Some(term) = b.get("term").and_then(Value::as_str) else {
        return refuse(400, "term must be a shell name");
    };
    let number = |k: &str| b.get(k).filter(|v| v.is_number());
    let size = term_size_json(number("cols"), number("rows"));
    let resume = b.get("resume") == Some(&Value::Bool(true));
    match t.restore_term(&s, term, size, resume).await {
        Ok(info) => Json(info).into_response(),
        Err((status, why)) => refuse(status, &why),
    }
}

/// `POST /api/keep`: the `keepShells` switch, saved through the config
/// queue, and a pass at once when it goes on, so the answer means the shells
/// held right now are written.
pub(super) async fn keep(
    State(s): State<Arc<AppState>>,
    Extension(t): Extension<Arc<Terms>>,
    body: axum::body::Bytes,
) -> Response {
    let b = match crate::runs::json_body(&body) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    if let Some(r) = body_null(&b, "on") {
        return r;
    }
    let Some(on) = b.get("on").and_then(Value::as_bool) else {
        return refuse(400, "on must be true or false");
    };
    let dir = s.config_dir.clone();
    let saved = tokio::task::spawn_blocking(move || {
        with_config_at(&dir, |cfg| {
            cfg["keepShells"] = json!(on);
            Ok(())
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    if let Err(e) = saved {
        return refuse(500, &e);
    }
    if on {
        // a pass already running read the switch before it was set, so it
        // is waited out and a fresh one taken
        t.ensure_loaded().await;
        t.kept_settled().await;
        t.keep_pass(&s).await;
    }
    Json(json!({ "keeping": on })).into_response()
}
