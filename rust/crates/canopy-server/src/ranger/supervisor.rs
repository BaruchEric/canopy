//! Adopt the ranger's tmux session and supervise one conversation per backend.
use super::files::write_private;
use crate::app::AppState;
use canopy_core::exec::{ExecOptions, ExecResult, exec};
use canopy_core::host::shell_quote;
use canopy_core::js::random_uuid;
use canopy_core::ranger::{
    RANGER_QUIET, RangerBriefVars, RangerLaunch, fresh_due, is_quiet, parse_record, patch_ranger,
    ranger_argv, ranger_brief, ranger_handle, ranger_hello, trust_prompt,
};
use canopy_core::route::{LaunchPick, Routing, resolve_agent};
use canopy_core::sessions::project_folder;
use canopy_core::term::TermSize;
use canopy_core::tmux::{self, RangerPane};
use canopy_core::types::now_ms;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DEFAULT_BRIEF: &str = include_str!("../../../../../lib/ranger.md");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Launch {
    Start,
    Retry,
    Restart,
    Fresh,
}

#[derive(Clone)]
pub(crate) struct View {
    pub state: &'static str,
    pub why: Option<String>,
    pub retry_at: Option<i64>,
    pub restarts: u32,
    pub live: bool,
    pub bytes: Option<u64>,
}

/// What an answer or a `ranger` frame is made from.
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub settings: Value,
    pub record: Value,
    pub view: View,
}

pub(crate) struct Supervisor {
    pub settings: Value,
    record: Value,
    loaded: bool,
    pub view: View,
    pane: Option<RangerPane>,
    no_server_since: Option<i64>,
    answering: Option<bool>,
    retry: Option<(i64, Launch)>,
    held: Option<(&'static str, String)>,
    trust: bool,
}

async fn command(argv: &[String], timeout_ms: u64) -> ExecResult {
    exec(
        argv,
        &ExecOptions {
            timeout_ms: Some(timeout_ms),
            ..Default::default()
        },
    )
    .await
}

impl Supervisor {
    pub fn new(settings: Value) -> Self {
        let state = if settings["on"] == true {
            "starting"
        } else {
            "off"
        };
        Self {
            settings,
            record: Value::Null,
            loaded: false,
            view: View {
                state,
                why: None,
                retry_at: None,
                restarts: 0,
                live: false,
                bytes: None,
            },
            pane: None,
            no_server_since: None,
            answering: None,
            retry: None,
            held: None,
            trust: false,
        }
    }

    fn state(&mut self, state: &'static str, why: Option<String>) {
        self.view.state = state;
        self.view.why = why;
    }

    async fn load(&mut self, dir: &Path) {
        if !self.loaded {
            let raw = tokio::fs::read(dir.join("state.json"))
                .await
                .ok()
                .and_then(|buf| serde_json::from_slice(&buf).ok());
            self.record = parse_record(raw.as_ref());
            self.loaded = true;
        }
    }

    /// The state as it stands, kept as the one a read during a launch sees.
    pub(crate) async fn publish(&mut self, ranger: &super::Ranger) -> Snapshot {
        self.load(&ranger.dir).await;
        let snapshot = Snapshot {
            settings: self.settings.clone(),
            record: self.record.clone(),
            view: self.view.clone(),
        };
        *ranger.published.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot.clone());
        snapshot
    }

    /// `tell()`: the `ranger` frame, when something in it changed. Every
    /// frame goes out under the supervisor's hold, so frames keep the order
    /// the states came in.
    pub(crate) async fn tell(&mut self, s: &AppState) -> Snapshot {
        let snapshot = self.publish(&s.ranger).await;
        crate::settings_reads::tell_snapshot(s, snapshot.clone()).await;
        snapshot
    }

    async fn save(&self, dir: &Path) -> Result<(), String> {
        let text = format!("{}\n", canopy_core::jsjson::stringify_pretty(&self.record));
        write_private(&dir.join("state.json"), &text)
            .await
            .map_err(|e| e.to_string())
    }

    fn home(&self, s: &AppState) -> String {
        if self.settings["home"] == "root" {
            s.root.clone()
        } else {
            format!("{}/ranger/home", s.config_dir)
        }
    }

    fn transcript(&self, s: &AppState) -> Option<PathBuf> {
        let session = self.record["session"].as_str()?;
        let path = self.record["home"].as_str().unwrap_or(&s.root);
        Some(
            Path::new(&crate::settings_reads::claude_home())
                .join("projects")
                .join(project_folder(path))
                .join(format!("{session}.jsonl")),
        )
    }

    /// JavaScript's `delete`: the other keys keep their order in state.json.
    /// (`Map::remove` swaps the last key into the gap.)
    fn forget(&mut self, fields: &[&str]) {
        if let Some(rec) = self.record.as_object_mut() {
            for field in fields {
                rec.shift_remove(*field);
            }
        }
    }

    fn refuse(&mut self, kind: Launch, state: &'static str, mut why: String) {
        self.held = if self.view.live && matches!(kind, Launch::Fresh | Launch::Restart) {
            why.push_str(" (it still runs as before)");
            Some((state, why.clone()))
        } else {
            None
        };
        self.state(state, Some(why));
        self.retry = Some((now_ms() + 30_000, kind));
    }

    fn backoff(&mut self, reason: Option<String>) {
        let fails = self.record["fails"].as_u64().unwrap_or(1);
        if fails >= 5 {
            self.record["gaveUp"] = json!(true);
            self.retry = None;
            self.view.retry_at = None;
            self.state(
                "gave-up",
                Some(reason.unwrap_or_else(|| {
                    format!("it exited {fails} times in a row; restart it by hand")
                })),
            );
            return;
        }
        let at = now_ms() + canopy_core::tasks::next_delay_with(fails, 1000, 60_000) as i64;
        self.view.retry_at = Some(at);
        self.retry = Some((at, Launch::Retry));
        let code = self.record["exitCode"]
            .as_i64()
            .map(|n| format!(" with {n}"))
            .unwrap_or_default();
        self.state(
            "backoff",
            Some(reason.unwrap_or_else(|| format!("exited{code}; starting again"))),
        );
    }

    /// `chan.onRangerGaveUp`: a DM to the human, echoed to the page as a
    /// `chan` frame when canopy's bot is the human's own handle.
    fn gave_up(&self, s: &AppState, text: String) {
        s.broker.notify_human(text, s.events.clone());
    }

    /// Current handle, session id and trust flag when the ranger is on.
    pub(crate) async fn nudge_target(
        &mut self,
        dir: &Path,
    ) -> Option<(String, Option<String>, bool)> {
        self.load(dir).await;
        if self.settings["on"] != true {
            return None;
        }
        Some((
            ranger_handle(&self.settings),
            self.record["session"].as_str().map(str::to_string),
            self.trust,
        ))
    }

    async fn end(&mut self, s: &AppState, base: &[String]) -> Result<(), String> {
        self.retry = None;
        self.view.retry_at = None;
        s.ranger.clear_pending_wake();
        let _ = command(&tmux::kill_args(base, &s.ranger.term), 10_000).await;
        self.pane = None;
        self.trust = false;
        self.view.live = false;
        self.record["exitedAt"] = json!(now_ms());
        self.record["exitCode"] = Value::Null;
        if let Some(terms) = s.shells.get() {
            terms.drop_ranger(&s.ranger.term);
        }
        self.save(&s.ranger.dir).await
    }

    pub async fn tick(&mut self, s: &AppState) -> Result<(), String> {
        let ranger = &s.ranger;
        self.load(&ranger.dir).await;
        let Some(terms) = s.shells.get() else {
            return Ok(());
        };
        let Some(base) = terms.tmux_base() else {
            if self.settings["on"] == true && self.view.state == "starting" {
                self.state("no-tmux", None);
            }
            return Ok(());
        };
        let listed = command(&tmux::ranger_panes_args(&base), 10_000).await;
        if *ranger.stop.borrow() {
            return Ok(());
        }
        let now = now_ms();
        if listed.code != 0 {
            self.answering = Some(false);
            if !tmux::no_server(&listed.stderr) {
                return Ok(());
            }
            if self.view.live && now - *self.no_server_since.get_or_insert(now) < 30_000 {
                return Ok(());
            }
        }
        self.answering = Some(true);
        self.no_server_since = None;
        let next = tmux::parse_ranger_panes(&listed.stdout, now)
            .into_iter()
            .find(|p| p.term_id == ranger.term);
        let died = (self.view.live && next.as_ref().is_none_or(|p| p.dead))
            || (self.pane.is_none()
                && next.as_ref().is_some_and(|p| p.dead)
                && self.record.get("exitedAt").is_none());
        if let Some(p) = &next {
            terms.hold_ranger(
                &ranger.term,
                &self.home(s),
                &ranger_handle(&self.settings),
                p.created_at,
            );
        } else if self.pane.is_some() {
            terms.drop_ranger(&ranger.term);
        }
        self.pane = next;
        self.view.live = self.pane.as_ref().is_some_and(|p| !p.dead);
        if died {
            self.trust = false;
            self.record["exitedAt"] = json!(now);
            self.record["exitCode"] = json!(self.pane.as_ref().and_then(|p| p.code));
            if self.settings["on"] == true {
                self.record["fails"] = json!(self.record["fails"].as_u64().unwrap_or(0) + 1);
                self.backoff(None);
                if self.view.state == "gave-up" {
                    self.gave_up(
                        s,
                        format!(
                            "the ranger on {} exited {} times in a row; canopy stopped restarting it",
                            ranger.backend, self.record["fails"]
                        ),
                    );
                }
            }
            self.save(&ranger.dir).await?;
        }
        if self.settings["on"] != true {
            if self.pane.is_some() {
                self.end(s, &base).await?;
            }
            self.state("off", None);
        } else if self.view.live {
            self.view.bytes = match self.transcript(s) {
                Some(file) => tokio::fs::metadata(file).await.ok().map(|m| m.len()),
                None => None,
            };
            let fresh = self.record["startedAt"]
                .as_i64()
                .is_some_and(|at| now - at < 120_000);
            if self.trust || fresh {
                let cards = s.registry.list();
                if self.live_card(&cards).is_some() {
                    self.trust = false;
                } else {
                    let screen =
                        command(&tmux::text_args(&base, &ranger.term, true, 0), 10_000).await;
                    self.trust = screen.code == 0 && trust_prompt(&screen.stdout);
                }
            }
            if self.trust {
                let home = self.home(s);
                let why = if self.settings["home"] == "root" {
                    format!(
                        "Claude asks whether to trust {home}, which also trusts every folder under it; open the ranger's shell and accept, or give it a folder of its own"
                    )
                } else {
                    format!(
                        "Claude asks whether to trust {home}, the ranger's own folder, or the projects folder it is given; open its shell and accept"
                    )
                };
                self.state("trust", Some(why));
            } else if let Some((state, why)) = self.held.clone() {
                self.state(state, Some(why));
            } else {
                self.state("running", None);
            }
            if self.record["fails"].as_u64().unwrap_or(0) > 0
                && self.record["startedAt"]
                    .as_i64()
                    .is_some_and(|at| now - at > 300_000)
            {
                self.forget(&["fails"]);
                self.save(&ranger.dir).await?;
            }
        } else if self.record["gaveUp"] == true {
            self.state(
                "gave-up",
                Some(format!(
                    "it exited {} times in a row; restart it by hand",
                    self.record["fails"].as_u64().unwrap_or(5)
                )),
            );
        } else if self.retry.is_none() {
            let kind = if self.record["fails"].as_u64().unwrap_or(0) > 0 {
                Launch::Retry
            } else {
                Launch::Start
            };
            self.launch(s, kind).await?;
        }
        Ok(())
    }

    pub(super) fn retry_at(&self) -> Option<i64> {
        self.retry.map(|(at, _)| at)
    }

    pub(super) async fn retry_due(&mut self, s: &AppState) -> Result<(), String> {
        if let Some((at, kind)) = self.retry
            && at <= now_ms()
        {
            self.retry = None;
            // A refused start's recheck, as `refuse()`'s timer picks it: a
            // restart or fresh start stays one, anything else is a retry while
            // deaths are on record and a start once there are none.
            let kind = match kind {
                Launch::Start | Launch::Retry
                    if self.held.is_none() && self.view.retry_at.is_none() =>
                {
                    if self.record["fails"].as_u64().unwrap_or(0) > 0 {
                        Launch::Retry
                    } else {
                        Launch::Start
                    }
                }
                kind => kind,
            };
            if self.held.is_some() || !self.view.live || self.view.retry_at.is_some() {
                self.launch(s, kind).await?;
            }
        }
        Ok(())
    }

    /// Starts claude, or puts a new one in place of what runs, then tells
    /// whatever it came to, as the hub's `launch()` does in its `finally`.
    pub async fn launch(&mut self, s: &AppState, kind: Launch) -> Result<(), String> {
        let launched = self.launch_once(s, kind).await;
        self.tell(s).await;
        launched
    }

    async fn launch_once(&mut self, s: &AppState, kind: Launch) -> Result<(), String> {
        let ranger = &s.ranger;
        self.load(&ranger.dir).await;
        // A periodic tick can have discovered no pane while an explicit
        // start was queued behind its tmux read. Once the tick has submitted
        // and adopted the pane, that stale Start request must not respawn it
        // a second time. Restart and Fresh remain explicit operations.
        if kind == Launch::Start && self.view.live {
            return Ok(());
        }
        self.retry = None;
        self.view.retry_at = None;
        if self.settings["on"] != true || !ranger.can_launch() {
            return Ok(());
        }
        let Some(base) = s.shells.get().and_then(|t| t.tmux_base()) else {
            self.state(
                "no-tmux",
                Some("the ranger needs tmux on this backend".into()),
            );
            return Ok(());
        };
        if self.answering == Some(false) {
            self.state("starting", Some("waiting for tmux to answer".into()));
            return Ok(());
        }
        if !s.backend()["harnesses"]
            .as_array()
            .is_some_and(|h| h.iter().any(|v| v == "claude"))
        {
            self.refuse(
                kind,
                "no-claude",
                format!("Claude Code is not installed on {}", ranger.backend),
            );
            return Ok(());
        }
        let raw = (s.config)().map_err(|e| e.to_string())?.raw;
        let agent = match route(&raw, &s.root, &self.settings) {
            Ok(a) => a,
            Err(why) => {
                self.refuse(kind, "error", why);
                return Ok(());
            }
        };
        let cards = s.registry.list();
        if !ranger.can_launch() {
            return Ok(());
        }
        if let Some(why) = self.taken(&cards, &ranger_handle(&self.settings), &ranger.backend) {
            self.refuse(kind, "handle-taken", why);
            return Ok(());
        }
        if let Err(e) = self.start_pane(s, &base, agent, kind).await {
            if !ranger.can_launch() {
                return Ok(());
            }
            self.record["fails"] = json!(self.record["fails"].as_u64().unwrap_or(0) + 1);
            let why = format!("could not start: {e}");
            self.backoff(Some(why.clone()));
            if self.view.state == "gave-up" {
                self.gave_up(
                    s,
                    format!(
                        "the ranger on {} {why}; canopy stopped trying",
                        ranger.backend
                    ),
                );
            }
            self.save(&ranger.dir).await?;
        }
        Ok(())
    }

    fn live_card<'a>(
        &self,
        cards: &'a [canopy_core::tailchan::AgentCard],
    ) -> Option<&'a canopy_core::tailchan::AgentCard> {
        let session = self.record["session"].as_str()?;
        cards.iter().find(|c| {
            c.session.as_deref() == Some(session)
                && canopy_core::agentstatus::is_live_agent(c.state)
        })
    }

    fn taken(
        &self,
        cards: &[canopy_core::tailchan::AgentCard],
        handle: &str,
        backend: &str,
    ) -> Option<String> {
        cards.iter().find_map(|card| {
            let other = &card.where_.canopy.as_ref()?.backend;
            (card.handle == handle
                && canopy_core::agentstatus::is_live_agent(card.state)
                && card.session.as_deref() != self.record["session"].as_str()
                && other != backend)
                .then(|| {
                    format!(
                        "@{handle} is live on {other}; give this backend's ranger another handle"
                    )
                })
        })
    }

    async fn start_pane(
        &mut self,
        s: &AppState,
        base: &[String],
        agent: Value,
        kind: Launch,
    ) -> Result<(), String> {
        let ranger = &s.ranger;
        let home = self.home(s);
        let now = now_ms();
        if self.settings["home"] != "root" {
            tokio::fs::create_dir_all(&home)
                .await
                .map_err(|e| e.to_string())?;
        }
        let moved = self.record["session"].is_string()
            && self.record["home"].as_str().unwrap_or(&s.root) != home;
        if !self.record["session"].is_string() || kind == Launch::Fresh || moved {
            if let Some(file) = self.transcript(s)
                && tokio::fs::metadata(&file).await.is_ok()
            {
                self.record["previous"] = json!(file);
            }
            self.record["session"] = json!(random_uuid());
            self.record["sessionAt"] = json!(now);
            self.view.bytes = None;
        }
        self.record["home"] = json!(home);
        let session = self.record["session"].as_str().unwrap().to_owned();
        let first = tokio::fs::metadata(self.transcript(s).unwrap())
            .await
            .is_err();
        let handle = ranger_handle(&self.settings);
        let telegram = self.settings["telegram"] == true;
        let previous = self.record["previous"].as_str().map(str::to_string);
        let hello = ranger_hello(if !first {
            "resume"
        } else if previous.is_some() {
            "fresh"
        } else {
            "new"
        });
        let template = tokio::fs::read_to_string(Path::new(&s.config_dir).join("ranger.md"))
            .await
            .unwrap_or_else(|_| DEFAULT_BRIEF.into());
        let brief = ranger_brief(
            &template,
            &RangerBriefVars {
                backend: ranger.backend.clone(),
                handle: handle.clone(),
                root: s.root.clone(),
                home: home.clone(),
                previous,
                telegram,
                harness_share: crate::settings_reads::ranger_harness_share(s).await,
            },
        );
        let brief_file = ranger.dir.join("brief.md");
        write_private(&brief_file, &format!("{brief}\n"))
            .await
            .map_err(|e| e.to_string())?;
        let own = home != s.root;
        let argv = ranger_argv(
            &RangerLaunch {
                settings: agent,
                session,
                first,
                brief_file: brief_file.display().to_string(),
                telegram,
                hello: Some(hello),
                add_dir: own.then(|| s.root.clone()),
            },
            Some(&canopy_core::store::providers_dir()),
        );
        let cmd = vec![
            crate::harnesses::user_shell(),
            "-lic".into(),
            format!(
                "cd -- {} && exec {}",
                shell_quote(&home),
                argv.iter()
                    .map(|v| shell_quote(v))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ];
        if !ranger.can_launch() {
            return Ok(());
        }
        let terms = s.shells.get().ok_or("tmux is unavailable")?;
        let mut env = terms.ranger_env(&ranger.term, &ranger.backend);
        env.extend([
            ("TAILCHAN_AS".into(), handle.clone()),
            ("TAILCHAN_NOTIFY_IDLE".into(), "off".into()),
        ]);
        if own {
            env.push((
                "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD".into(),
                "1".into(),
            ));
        }
        // told before tmux is asked, as the hub does: the page shows
        // "starting" while the session comes up, and a read meanwhile says so
        self.state("starting", None);
        self.tell(s).await;
        let mut made = false;
        if command(&tmux::has_args(base, &ranger.term), 10_000)
            .await
            .code
            != 0
        {
            let result = command(
                &tmux::ranger_session_args(
                    base,
                    &ranger.term,
                    &home,
                    TermSize {
                        cols: 160,
                        rows: 45,
                    },
                ),
                15_000,
            )
            .await;
            if result.code != 0 && !result.stderr.contains("duplicate session") {
                return Err(reason(&result, "tmux could not make the ranger's session"));
            }
            made = result.code == 0;
        }
        if !ranger.can_launch() {
            if made {
                command(&tmux::kill_args(base, &ranger.term), 10_000).await;
            }
            return Ok(());
        }
        let respawn = command(
            &tmux::respawn_args(base, &ranger.term, &cmd, Some(&home), &env),
            10_000,
        )
        .await;
        if respawn.code != 0 {
            if made {
                command(&tmux::kill_args(base, &ranger.term), 10_000).await;
            }
            return Err(reason(&respawn, "tmux could not start the ranger"));
        }
        // An off patch is waiting for this lock and will remove the submitted pane.
        // A server shutdown leaves the pane and its record available for adoption.
        if !ranger.enabled.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        self.record["startedAt"] = json!(now);
        self.forget(&["exitedAt", "exitCode"]);
        if kind == Launch::Retry {
            self.view.restarts += 1;
        } else {
            self.forget(&["fails", "gaveUp"]);
        }
        self.trust = false;
        self.held = None;
        self.view.live = true;
        self.pane = Some(RangerPane {
            term_id: ranger.term.clone(),
            dead: false,
            code: None,
            created_at: now,
            activity_at: Some(now),
        });
        if !*ranger.stop.borrow() {
            terms.hold_ranger(&ranger.term, &home, &handle, now);
            self.state("running", None);
        }
        self.save(&ranger.dir).await
    }

    pub async fn fresh_check(&mut self, s: &AppState) -> Result<(), String> {
        if !self.view.live || self.trust || self.settings["on"] != true {
            return Ok(());
        }
        s.ranger.read_telegram().await;
        self.tell(s).await;
        let now = now_ms() as f64;
        if fresh_due(
            now,
            &self.settings["fresh"],
            self.record["sessionAt"].as_f64(),
            self.view.bytes.map(|b| b as f64),
        )
        .is_none()
        {
            return Ok(());
        }
        let cards = s.registry.list();
        let card = self
            .live_card(&cards)
            .and_then(|c| serde_json::to_value(c).ok());
        let input = s
            .shells
            .get()
            .and_then(|t| t.ranger_last_input(&s.ranger.term));
        if is_quiet(
            now,
            card.as_ref(),
            self.pane
                .as_ref()
                .and_then(|p| p.activity_at)
                .map(|n| n as f64),
            input.map(|n| n as f64),
            Some(RANGER_QUIET),
        ) {
            self.launch(s, Launch::Fresh).await?;
        }
        Ok(())
    }
}

/// `applyPatch()`: the settings saved and acted on, and the state it left,
/// read before the next request can take the supervisor.
pub(crate) async fn patch(s: &Arc<AppState>, body: &Value) -> Result<Snapshot, (u16, String)> {
    let mut previous = s.ranger.patch_settings.lock().await;
    let next = patch_ranger(&previous, body).map_err(|e| (400, e))?;
    if next["on"] == true && s.shells.get().and_then(|t| t.tmux_base()).is_none() {
        return Err((503, "the ranger needs tmux on this backend".into()));
    }
    if previous["profile"] != next["profile"] {
        let raw = (s.config)().map_err(|e| (500, e.to_string()))?.raw;
        route(&raw, &s.root, &next).map_err(|e| (400, e))?;
    }
    if ranger_handle(&next) != ranger_handle(&previous) {
        let cards = s.registry.list();
        let mut supervisor = s.ranger.supervisor.lock().await;
        supervisor.load(&s.ranger.dir).await;
        if let Some(why) = supervisor.taken(&cards, &ranger_handle(&next), &s.ranger.backend) {
            return Err((
                409,
                why.replace(
                    "give this backend's ranger another handle",
                    "pick another handle",
                ),
            ));
        }
    }
    let dir = s.config_dir.clone();
    let saved = next.clone();
    tokio::task::spawn_blocking(move || {
        canopy_core::store::with_config_at(&dir, |cfg| {
            cfg["ranger"] = saved;
            Ok(())
        })
    })
    .await
    .map_err(|e| (500, e.to_string()))?
    .map_err(|e| (500, e))?;
    s.ranger
        .enabled
        .store(next["on"] == true, std::sync::atomic::Ordering::Release);
    *previous = next.clone();
    let mut supervisor = s.ranger.supervisor.lock().await;
    supervisor.load(&s.ranger.dir).await;
    let old = std::mem::replace(&mut supervisor.settings, next);
    s.ranger.read_telegram().await;
    if supervisor.settings["on"] != true {
        supervisor.held = None;
        if let Some(base) = s.shells.get().and_then(|t| t.tmux_base()) {
            supervisor.end(s, &base).await.map_err(|e| (500, e))?;
        }
        supervisor.state("off", None);
    } else if old["on"] != true {
        supervisor.forget(&["gaveUp", "fails"]);
        supervisor
            .launch(s, Launch::Start)
            .await
            .map_err(|e| (500, e))?;
    } else if supervisor.view.live
        && ["profile", "handle", "telegram", "home"]
            .iter()
            .any(|k| old[k] != supervisor.settings[k])
    {
        supervisor
            .launch(s, Launch::Restart)
            .await
            .map_err(|e| (500, e))?;
    }
    Ok(supervisor.tell(s).await)
}

fn route(raw: &Value, root: &str, settings: &Value) -> Result<Value, String> {
    let profile = settings["profile"].as_str();
    let pick = profile.map(|p| LaunchPick::Profile(p.to_string()));
    let agent = resolve_agent(
        &Routing::from_config(raw),
        root,
        "shell",
        pick.as_ref(),
        None,
    )
    .settings;
    if let Some(h) = agent["harness"].as_str().filter(|h| *h != "claude") {
        let who = profile.map_or_else(|| "the shell route".into(), |p| format!("the profile {p}"));
        return Err(format!("the ranger runs Claude Code; {who} is {h}"));
    }
    Ok(agent)
}

fn reason(result: &ExecResult, fallback: &str) -> String {
    let reason = result.stderr.trim();
    if reason.is_empty() {
        fallback.into()
    } else {
        reason.into()
    }
}

#[cfg(test)]
mod tests;
