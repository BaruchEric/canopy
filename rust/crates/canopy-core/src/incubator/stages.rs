//! The queue and what it starts: a stage's flow and what its end brings,
//! the retro, canopy's own ship and the hand-off of an extend's branch.

use super::change::{Changed, sub};
use super::{H, Incubator, SEED_MOVED, STAGE_WAIT_MAX, State, del, last_flow, set, text};
use crate::clips::js_slice;
use crate::deploy::is_vercel_app_url;
use crate::firebase::firebase_project_id;
use crate::js::{field, list_at, num, num_at, str_at, truthy, truthy_at};
use crate::jsjson::stringify_pretty;
use crate::pathx::{dirname, join, js_len, js_trim, js_trim_end, js_ws};
use crate::retro::{
    RETRO_CONCURRENCY, RETRO_FILES, RETRO_UNATTENDED, RETRO_WAIT_MAX, flow_digest, park_retro_due,
    parse_advice, retro_note, retro_record,
};
use crate::runerror::{PARK_DETAIL_MAX, PARK_LINE_MAX, park_detail, plain_run_error};
use crate::scan::SEEDS_DIR;
use crate::seedsource::{PendingRework, RebuildKind, RebuildSpec, SwappingHook};
use crate::shipper::{BranchPush, NameClaim};
use crate::sprout::{
    BUILD_FILES, HAND_OFF, RUNNING_STATUSES, SCOUT_FILES, SEED_FILES, SHELL_STAGES, SHIP,
    SPROUT_CONCURRENCY, brief_title, extend_branch, holds_slot, host_line, inputs_index,
    is_build_workflow, is_own_step, next_workflow, one_line, parse_pick, parse_questions,
    parse_summaries, phase_refusal, pick_refusal, sprout_ended, stage_note, status_for,
    with_inputs_read, with_record_read, with_shell, with_summaries, with_workspace_read,
    work_refusal, workspace_line,
};
use crate::workflow::unattended_refusal;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// `flow.steps[flow.current]`
fn cur_step(f: &Value) -> Option<&Value> {
    let at = num_at(f, "current").filter(|n| *n >= 0.0)?;
    list_at(f, "steps").get(at as usize)
}

/// `a ?? b` over a step's words: the string there, or None
fn said<'a>(v: Option<&'a Value>, k: &str) -> Option<&'a str> {
    v.and_then(|v| str_at(v, k))
}

/// A run's error as a park's line says it: plainly when runerror.rs knows
/// it, else its first line, cut short. The raw words go behind the line as
/// the park's detail whenever the line does not carry them whole.
fn run_words(error: &str) -> (String, Option<String>) {
    let raw = match js_trim(error) {
        "" => "the run failed",
        raw => raw,
    };
    if let Some(plain) = plain_run_error(raw) {
        return (plain, Some(park_detail(raw, PARK_DETAIL_MAX)));
    }
    let first = js_trim(raw.split('\n').next().unwrap_or(""));
    let line = if js_len(first) > PARK_LINE_MAX {
        format!("{}…", js_trim_end(&js_slice(first, PARK_LINE_MAX - 1)))
    } else {
        first.to_string()
    };
    if line == raw {
        (line, None)
    } else {
        (line, Some(park_detail(raw, PARK_DETAIL_MAX)))
    }
}

/// the end of a failed check's output, for the park it brought
fn check_detail(step: Option<&Value>) -> Option<String> {
    let check = step?.get("check").filter(|c| truthy(Some(c)))?;
    let output = str_at(check, "output").unwrap_or("");
    (num_at(check, "exit") != Some(0.0) && !js_trim(output).is_empty())
        .then(|| park_detail(output, PARK_DETAIL_MAX))
}

/// `JSON.stringify(v, null, 1)`: the two-space form with each level's
/// indent halved. A string holds no raw newline, so a line's leading
/// spaces are its indent alone.
fn indent_one(v: &Value) -> String {
    stringify_pretty(v)
        .split('\n')
        .map(|line| {
            let pad = line.len() - line.trim_start_matches(' ').len();
            format!("{}{}", " ".repeat(pad / 2), &line[pad..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// the asked name is answered and on record as the thing itself
fn unask(s: &mut Value, what: &str) {
    if !truthy_at(s, "shipAsked") {
        return;
    }
    let asked = sub(s, "shipAsked");
    del(asked, what);
    if asked.get("repo").is_none() && asked.get("project").is_none() {
        del(s, "shipAsked");
    }
}

fn retro_state(s: &Value) -> Option<&str> {
    s.get("retro").and_then(|r| str_at(r, "state"))
}

/// what a section leaves to do once it ends
enum Next {
    Nothing,
    /// the save, the broadcast and the note, then the queue when `true`
    Changed(Changed, bool),
    /// a stage ended done: read what it wrote
    Read(String),
}

impl Incubator {
    fn snap(&self, h: &H) -> Value {
        self.lock().at(h).clone()
    }

    async fn after(&self, c: Option<Changed>, pump: bool) {
        let Some(c) = c else { return };
        self.changed_b(c).await;
        if pump {
            self.pump();
        }
    }

    /* ---------- stages ---------- */

    /// Starts queued, prepared sprouts, oldest first, while a slot is free.
    /// While `isolation` says why no stage may start, a sprout whose next
    /// step is a stage stays queued and claims no slot; one at canopy's own
    /// ship or hand-off still goes.
    pub fn pump(&self) {
        let mut sect = self.lock();
        self.pump_in(&mut sect);
    }

    pub(crate) fn pump_in(&self, st: &mut State) {
        if self.detached() || !self.deps().autostart {
            return;
        }
        let why = self.deps().isolation.as_ref().and_then(|f| f());
        let listed = st.listed();
        let holding = listed
            .iter()
            .filter(|h| {
                let s = st.at(h);
                let cur = self.current_flow(s);
                holds_slot(s, cur.as_ref().and_then(|f| str_at(f, "status")))
            })
            .count();
        let mut free = SPROUT_CONCURRENCY as i64 - holding as i64;
        // a retro looking back on its park finishes first: a stage beside it would not start
        let mut queued: Vec<H> = listed
            .iter()
            .filter(|h| {
                let s = st.at(h);
                str_at(s, "status") == Some("queued")
                    && truthy_at(s, "prepared")
                    && !st.busy.contains_key(&*h.id)
                    && retro_state(s) != Some("running")
            })
            .cloned()
            .collect();
        let created = |h: &H| num_at(st.at(h), "createdAt").unwrap_or(0.0);
        queued.sort_by(|a, b| {
            created(a)
                .partial_cmp(&created(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // apart from the slots: a sprout bound for a stage is held for the
        // runner whether or not a slot is free for it
        let stage_bound = queued
            .iter()
            .any(|h| !is_own_step(&next_workflow(st.at(h))));
        let held = why.clone().filter(|_| stage_bound);
        for h in &queued {
            if free <= 0 {
                break;
            }
            let name = next_workflow(st.at(h));
            if why.is_some() && !is_own_step(&name) {
                continue;
            }
            free -= 1;
            // the slot is claimed here, before anything awaits
            let s = st.sp(h);
            set(s, "status", status_for(&name, None));
            del(s, "parked");
            let (me, hh) = (self.clone(), h.clone());
            self.track(async move {
                if name == SHIP {
                    me.ship(&hh).await;
                } else if name == HAND_OFF {
                    me.hand_off(&hh).await;
                } else {
                    me.start_stage(&hh, &name).await;
                }
            });
        }
        if self.set_held(held.clone())
            && let Some(told) = &self.deps().on_waiting
        {
            told(held.as_deref());
        }
        self.retros(st, why.as_deref());
    }

    /// The server's clock: a park comes due a day on with nothing else
    /// happening, a vault write that failed is tried again, and a stage
    /// waiting on a prompt too long parks.
    pub fn tick(&self) {
        let mut sect = self.lock();
        self.stage_waits(&mut sect);
        self.pump_in(&mut sect);
        if self.detached() {
            return;
        }
        for h in sect.listed() {
            let vault = sect.at(&h).get("vault");
            let owed =
                vault.is_some_and(|v| truthy_at(v, "noteOwed") || !list_at(v, "owed").is_empty());
            if owed {
                self.note(&mut sect, &h, None);
            }
        }
    }

    /// A stage flow waiting on a permission or a question past
    /// `STAGE_WAIT_MAX` parks its project with the reason, once per wait,
    /// and again that long after a resume that leaves the prompt
    /// unanswered. The flow stays, with its slot as at a gate: an answer
    /// still reaches the run and the stage goes on, and stop ends it.
    fn stage_waits(&self, st: &mut State) {
        let at = self.now();
        for (id, since) in st.stage_waiting.clone() {
            let f = self.deps().flows.get(&id);
            let waiting = f.as_ref().and_then(|f| str_at(f, "status")) == Some("waiting");
            let held = st.owner_of(&id).and_then(|h| {
                let s = st.at(&h);
                let (_, entry) = last_flow(s)?;
                let live = str_at(entry, "flowId") == Some(id.as_str())
                    && !truthy_at(entry, "outcome")
                    && !sprout_ended(s)
                    && waiting;
                live.then(|| (h.clone(), text(entry, "workflow"), text(s, "status")))
            });
            let Some((h, workflow, status)) = held else {
                st.stage_waiting.retain(|x| x.0 != id);
                continue;
            };
            if at - since < STAGE_WAIT_MAX || status == "parked" {
                continue;
            }
            st.stage_waiting.retain(|x| x.0 != id);
            let step = said(f.as_ref().and_then(cur_step), "name")
                .unwrap_or("current")
                .to_string();
            let minutes = crate::js::number_string(crate::js::round(STAGE_WAIT_MAX / 60_000.0));
            let reason = format!(
                "{workflow}'s {step} step has waited {minutes} minutes on a permission or a question no one answered. Answer it and the stage goes on, or stop the project"
            );
            let c = self.park_a(st, &h, &reason, None);
            let me = self.clone();
            self.track(async move { me.after(c, false).await });
        }
    }

    /* ---------- retro ---------- */

    /// whether the sprout's stage flow is alive: a retro waits for it
    fn flow_alive(&self, s: &Value) -> bool {
        self.current_flow(s).is_some_and(|f| super::flow_active(&f))
    }

    /// Parks a day old come due; due retros start, oldest first, at most
    /// `RETRO_CONCURRENCY` running and none while stages wait. None holds a
    /// sprout's slot.
    fn retros(&self, st: &mut State, why: Option<&str>) {
        let at = self.now();
        for h in st.listed() {
            let s = st.at(&h);
            let r = s.get("retro");
            let due_park = r.is_some_and(|r| {
                str_at(r, "state") == Some("due") && str_at(r, "for") == Some("park")
            });
            if due_park && str_at(s, "status") != Some("parked") {
                // the park ended before its retro ran: an end looks back instead, a stage going on needs none
                if sprout_ended(s) {
                    set(sub(st.sp(&h), "retro"), "for", "end");
                } else {
                    st.retro_drop(&h);
                }
            } else if park_retro_due(s, at, self.flow_alive(s)) {
                let flows = list_at(s, "flows").len();
                let r = json!({ "for": "park", "state": "due", "at": num(at), "flowsSeen": flows, "tries": 0 });
                st.retro_new(&h, r);
            } else {
                continue;
            }
            let c = self.changed_a(st, &h, None);
            let me = self.clone();
            self.track(async move { me.changed_b(c).await });
        }
        for h in st.listed() {
            let r = st.at(&h).get("retro");
            let Some(fid) = said(r, "flowId")
                .filter(|f| !f.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let since = (retro_state(st.at(&h)) == Some("running"))
                .then(|| st.retro_waiting.get(&fid).copied())
                .flatten();
            if !since.is_some_and(|since| at - since >= RETRO_WAIT_MAX) {
                continue;
            }
            st.retro_waiting.remove(&fid);
            let f = self.deps().flows.get(&fid);
            // failed first, so the stop's own event finds the retro over
            let minutes = crate::js::number_string(crate::js::round(RETRO_WAIT_MAX / 60_000.0));
            let reason = format!("the retro waited {minutes} minutes on a prompt no one answers");
            let c = self.retro_failed_a(st, &h, &reason);
            let me = self.clone();
            self.track(async move { me.after(c, true).await });
            if let Some(f) = f {
                self.stop_flow(st, &f);
            }
        }
        if why.is_some() {
            return;
        }
        let listed = st.listed();
        let running = listed
            .iter()
            .filter(|h| retro_state(st.at(h)) == Some("running"))
            .count();
        // the retros that may start now, oldest first
        let room = RETRO_CONCURRENCY.saturating_sub(running);
        let mut due: Vec<H> = listed
            .into_iter()
            .filter(|h| {
                let s = st.at(h);
                retro_state(s) == Some("due")
                    && !st.busy.contains_key(&*h.id)
                    && !self.flow_alive(s)
            })
            .collect();
        let since = |h: &H| {
            st.at(h)
                .get("retro")
                .and_then(|r| num_at(r, "at"))
                .unwrap_or(0.0)
        };
        due.sort_by(|a, b| {
            since(a)
                .partial_cmp(&since(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for h in due.into_iter().take(room) {
            // claimed here, before anything awaits
            let r = sub(st.sp(&h), "retro");
            let tries = num_at(r, "tries").unwrap_or(0.0) + 1.0;
            set(r, "state", "running");
            set(r, "tries", num(tries));
            let (me, which) = (self.clone(), st.retro_id(&h));
            self.track(async move { me.start_retro(&h, which).await });
        }
    }

    async fn start_retro(&self, h: &H, which: u64) {
        if let Err(err) = self.start_retro_steps(h, which).await {
            self.retro_failed(h, &format!("the retro did not start: {err}"))
                .await;
        }
    }

    async fn start_retro_steps(&self, h: &H, which: u64) -> Result<(), String> {
        let s = self.snap(h);
        if !truthy_at(&s, "retro") {
            return Ok(());
        }
        let Some(repo) = (self.deps().repo)(text(&s, "repoId")).await else {
            self.retro_failed(h, "the seed folder is gone").await;
            return Ok(());
        };
        let Some(wf) = (self.deps().workflow)("retro".into()).await? else {
            self.retro_failed(h, "the retro workflow is not installed")
                .await;
            return Ok(());
        };
        let known = match &self.deps().advice {
            Some(advice) => advice.known().await.unwrap_or_default(),
            None => vec![],
        };
        let record = {
            let sect = self.lock();
            let s = sect.at(h);
            // a flow that ended with no digest on record (a stop's) is read now, while the flows still have it
            let mut now: HashMap<String, Value> = HashMap::new();
            for f in list_at(s, "flows") {
                let id = text(f, "flowId");
                let live = (!truthy_at(f, "digest"))
                    .then(|| self.deps().flows.get(&id))
                    .flatten();
                if let Some(live) = live {
                    now.insert(id, flow_digest(&live));
                }
            }
            format!("{}\n", indent_one(&retro_record(s, &now, &known)))
        };
        let seeds_dir = join(&self.deps().root, SEEDS_DIR);
        let share = &self.deps().share;
        let file = share.record(&seeds_dir, &h.id, &record).await?;
        if self.lock().gone(h) {
            // dismissed while the record was written: its forget ran first, so this copy goes now
            if let Err(err) = share.forget(&seeds_dir, &h.id).await {
                self.log(&format!("shared copies of {} not removed: {err}", h.id));
            }
            return Ok(());
        }
        let note = {
            let sect = self.lock();
            if self.detached() || sect.retro_id(h) != which {
                return Ok(());
            }
            retro_note(sect.at(h), &file)
        };
        let mut workflow = with_record_read(&wf, &dirname(&file));
        set(&mut workflow, "unattended", RETRO_UNATTENDED);
        if let Some(refusal) = unattended_refusal(&workflow, "an incubator stage") {
            self.retro_failed(h, &refusal).await;
            return Ok(());
        }
        let flow = self.deps().flows.start(repo, workflow, note).await?;
        let fid = text(&flow, "id");
        let c = {
            let mut sect = self.lock();
            if sect.retro_id(h) == which {
                set(sub(sect.sp(h), "retro"), "flowId", fid.clone());
            }
            if sect.gone(h) {
                self.stop_flow(&mut sect, &flow);
                return Ok(());
            }
            self.changed_a(&mut sect, h, None)
        };
        self.changed_b(c).await;
        // a flow that ended inside start is read now, as launch does
        let fresh = self.deps().flows.get(&fid).unwrap_or(flow);
        self.on_flow(&fresh);
        Ok(())
    }

    /// the retro's flow moved; nothing here touches the sprout's status
    pub(crate) async fn retro_moved(&self, h: H, flow: Value) {
        let which;
        let failed = {
            let mut sect = self.lock();
            let fid = text(&flow, "id");
            let ours = sect.at(&h).get("retro").is_some_and(|r| {
                str_at(r, "flowId") == Some(fid.as_str()) && str_at(r, "state") == Some("running")
            });
            if self.detached() || !ours {
                return;
            }
            which = sect.retro_id(&h);
            let status = str_at(&flow, "status").unwrap_or("");
            if status == "waiting" {
                // the backstop's clock: the tick fails a retro that waits too long
                let now = self.now();
                sect.retro_waiting.entry(fid).or_insert(now);
                return;
            }
            sect.retro_waiting.remove(&fid);
            if status == "working" {
                return;
            }
            let step = cur_step(&flow);
            let parked_for = str_at(&flow, "parkedFor");
            // the stage runner was away: the flows run the step again on its
            // hello, as for any stage. Held for capacity (a run that hit the
            // plan's limit, or a start the governor held): the flows let it go
            // after the reset. Neither is a wait on a prompt, so the backstop's
            // clock does not run.
            if status == "gated" && matches!(parked_for, Some("stage" | "capacity")) {
                return;
            }
            if status == "gated" {
                // a retro never waits on the user at a gate: out of retries or budget,
                // or after a run that ended in an error, it ends
                self.stop_flow(&mut sect, &flow);
                let why = if parked_for == Some("failed") {
                    format!(
                        "the retro failed: {}",
                        said(step, "reason").unwrap_or("the run failed")
                    )
                } else {
                    format!(
                        "the retro stopped at {}: {}",
                        said(step, "name").unwrap_or("a gate"),
                        said(step, "reason").unwrap_or("a gate")
                    )
                };
                Some(self.retro_failed_a(&mut sect, &h, &why))
            } else if status != "done" {
                let error = str_at(&flow, "error").filter(|e| !e.is_empty());
                let tail = error.map_or(String::new(), |e| format!(": {e}"));
                Some(self.retro_failed_a(&mut sect, &h, &format!("the retro {status}{tail}")))
            } else {
                None
            }
        };
        if let Some(c) = failed {
            return self.after(c, true).await;
        }
        if let Err(err) = self.retro_done(&h, which).await {
            self.retro_failed(&h, &format!("could not take the retro in: {err}"))
                .await;
        }
    }

    async fn retro_done(&self, h: &H, which: u64) -> Result<(), String> {
        let s = self.snap(h);
        let seed = text(&s, "seedPath");
        let seeds = &self.deps().seeds;
        let Some(words) = seeds.read(&seed, ".canopy/advice.json").await? else {
            self.retro_failed(h, "the retro wrote no .canopy/advice.json")
                .await;
            return Ok(());
        };
        let advice = match parse_advice(&words) {
            Ok(advice) => advice,
            Err(err) => {
                let why = format!("the retro wrote advice canopy cannot read: {err}");
                self.retro_failed(h, &why).await;
                return Ok(());
            }
        };
        // The retro adds its two notes on top of the build accepted for the
        // ship. The seed is the one accepted still, so `builtHead` moves with
        // the retro's commit: left behind, the ship after a resume would read
        // it as the seed moved. A seed that had moved already stays moved.
        let s = self.snap(h);
        let extend = s.get("work").and_then(|w| str_at(w, "kind")) == Some("extend");
        let before = if s.get("builtHead").is_some() && !extend {
            Some(seeds.head_of(&seed).await?)
        } else {
            None
        };
        let title = text(&self.snap(h), "title");
        let head = self
            .commit_files(h, RETRO_FILES, &format!("retro: {title}"))
            .await?;
        let title = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            if let (Some(head), Some(before)) = (head.filter(|x| !x.is_empty()), before)
                && str_at(s, "builtHead") == Some(before.as_str())
            {
                set(s, "builtHead", head);
            }
            text(s, "title")
        };
        if let Some(sink) = &self.deps().advice {
            sink.fold(advice.clone(), &h.id, &title).await?;
        }
        let c = {
            let mut sect = self.lock();
            if sect.gone(h) || sect.retro_id(h) != which {
                return Ok(());
            }
            let now = self.now();
            let r = sub(sect.sp(h), "retro");
            set(r, "state", "done");
            set(r, "endedAt", num(now));
            let kept: Vec<Value> = advice
                .iter()
                .map(|a| json!({ "key": a.key, "lesson": a.lesson }))
                .collect();
            set(r, "advice", Value::Array(kept));
            del(r, "reason");
            self.changed_a(&mut sect, h, None)
        };
        self.changed_b(c).await;
        self.pump();
        Ok(())
    }

    /// `retro_failed`, up to its first await
    fn retro_failed_a(&self, st: &mut State, h: &H, reason: &str) -> Option<Changed> {
        if !truthy_at(st.at(h), "retro") || st.gone(h) {
            return None;
        }
        let now = self.now();
        let r = sub(st.sp(h), "retro");
        set(r, "state", "failed");
        set(r, "reason", one_line(reason, 300));
        set(r, "endedAt", num(now));
        Some(self.changed_a(st, h, None))
    }

    /// a retro ends failed; the sprout's own status and park reason stay as they were
    async fn retro_failed(&self, h: &H, reason: &str) {
        let c = {
            let mut sect = self.lock();
            self.retro_failed_a(&mut sect, h, reason)
        };
        self.after(c, true).await;
    }

    /// pump set the status, so this sprout holds a slot: any error on the
    /// way parks it, which gives the slot back
    async fn start_stage(&self, h: &H, name: &str) {
        if let Err(err) = self.launch(h, name).await {
            self.park(h, &format!("{name} did not start: {err}"), true, None)
                .await;
        }
    }

    async fn launch(&self, h: &H, name: &str) -> Result<(), String> {
        let s = self.snap(h);
        let seed = text(&s, "seedPath");
        let Some(repo) = (self.deps().repo)(text(&s, "repoId")).await else {
            self.park(h, "the seed folder is gone", true, None).await;
            return Ok(());
        };
        let Some(mut wf) = (self.deps().workflow)(name.to_string()).await? else {
            let why = format!("the {name} workflow is not installed");
            self.park(h, &why, true, None).await;
            return Ok(());
        };
        // the stage reads copies under the seeds dir's .shared, never canopy's config dir or the root
        let seeds_dir = join(&self.deps().root, SEEDS_DIR);
        let share = &self.deps().share;
        let from = self.deps().store.inputs_dir(&h.id);
        let inputs = share.inputs(&seeds_dir, &h.id, &from).await?;
        let ws = if name == "scout" {
            Some(
                share
                    .workspace(&seeds_dir, &self.deps().root, &h.id)
                    .await?,
            )
        } else {
            None
        };
        if name == "clarify" {
            // the last pass's questions never pass this one's check
            self.deps()
                .seeds
                .remove(&seed, ".canopy/questions.json")
                .await?;
            wf = with_inputs_read(&wf, &inputs);
        }
        if let Some(ws) = &ws {
            wf = with_workspace_read(&wf, ws);
        }
        let s = self.snap(h);
        let build = s
            .get("pick")
            .filter(|p| is_build_workflow(name) && truthy(Some(p)))
            .cloned();
        if let Some(build) = &build {
            if let Some(refused) = work_refusal(s.get("work"), build) {
                self.park(h, &refused, true, None).await;
                return Ok(());
            }
            if str_at(build, "kind") != Some("new")
                && !truthy_at(&s, "work")
                && let Some(why) = self.rebuild(h, build).await?
            {
                self.park(h, &why, true, None).await;
                return Ok(());
            }
        }
        if self.deps().shell && SHELL_STAGES.contains(&name) {
            wf = with_shell(&wf);
        }
        // A step that asks, or waits for a go, is refused: no one attends a stage.
        if let Some(refusal) = unattended_refusal(&wf, "an incubator stage") {
            self.park(h, &refusal, true, None).await;
            return Ok(());
        }
        let note = {
            let sect = self.lock();
            let s = sect.at(h);
            if self.detached() || str_at(s, "status") == Some("stopped") {
                return Ok(());
            }
            let parts = [
                stage_note(s, &inputs),
                ws.as_deref().map(workspace_line).unwrap_or_default(),
                build.as_ref().map(host_line).unwrap_or_default(),
            ];
            let said: Vec<&str> = parts
                .iter()
                .map(String::as_str)
                .filter(|p| !p.is_empty())
                .collect();
            said.join(" ")
        };
        let flow = self.deps().flows.start(repo, wf, note).await?;
        let fid = text(&flow, "id");
        let (c, follow) = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            let mut flows = list_at(s, "flows").to_vec();
            flows.push(json!({ "workflow": name, "flowId": fid }));
            set(s, "flows", Value::Array(flows));
            if sprout_ended(s) {
                // a stop that landed while the flow was starting ends it too
                self.stop_flow(&mut sect, &flow);
                (self.changed_a(&mut sect, h, None), false)
            } else {
                if name == "clarify" {
                    set(s, "reclarify", false);
                }
                (self.changed_a(&mut sect, h, None), true)
            }
        };
        self.changed_b(c).await;
        if follow {
            // The flows may have ended the flow inside start (a runner that
            // throws, a missing harness) and broadcast it before it was ours:
            // read it now as a transition, so a flow that never ran parks the
            // sprout and frees the slot
            let fresh = self.deps().flows.get(&fid).unwrap_or(flow);
            self.on_flow(&fresh);
        }
        Ok(())
    }

    /// Swaps the notes-only seed for a clone of what a renovate or extend
    /// pick names, once: `work` on record means it is done. The park
    /// reason, or None once the seed is rebuilt.
    async fn rebuild(&self, h: &H, p: &Value) -> Result<Option<String>, String> {
        let Some(source) = self.deps().source.clone() else {
            return Ok(Some(
                "this backend cannot rebuild a seed for a renovate or extend pick".into(),
            ));
        };
        let target = js_trim(str_at(p, "target").unwrap_or("")).to_string();
        let kind = str_at(p, "kind").unwrap_or("");
        let s = self.snap(h);
        // the swap is on the record before it happens, and the last one's is
        // handed back, so a restart in between never rebuilds a rebuilt seed
        let pending: Option<PendingRework> = s
            .get("rework")
            .filter(|r| truthy(Some(r)))
            .and_then(|r| serde_json::from_value(r.clone()).ok());
        let (me, hh) = (self.clone(), h.clone());
        let swapping: SwappingHook = Arc::new(move |pending: PendingRework| {
            let (me, hh) = (me.clone(), hh.clone());
            Box::pin(async move {
                let c = {
                    let mut sect = me.lock();
                    let rework = serde_json::to_value(&pending).map_err(|e| e.to_string())?;
                    set(sect.sp(&hh), "rework", rework);
                    me.changed_a(&mut sect, &hh, None)
                };
                me.changed_b(c).await;
                Ok(())
            })
        });
        let spec = |kind: RebuildKind, from: String, target: Option<String>| RebuildSpec {
            kind,
            seed_path: text(&s, "seedPath"),
            id: h.id.to_string(),
            slug: text(&s, "slug"),
            from,
            target,
            pending: pending.clone(),
            swapping: Some(swapping.clone()),
        };
        // the outer error is a throw, which the park words; the inner one is the park's own reason
        let tried: Result<Result<crate::seedsource::SproutWork, String>, String> = async {
            if kind == "renovate" {
                let Some(license) = source.upstream_license(target.clone()).await? else {
                    return Ok(Err(format!(
                        "GitHub names no license for {target}, so canopy will not renovate it"
                    )));
                };
                if Some(license.as_str()) != str_at(p, "license") {
                    return Ok(Err(format!(
                        "GitHub says {target} is {license}, not the {} scout read",
                        str_at(p, "license").unwrap_or("license")
                    )));
                }
                let spec = spec(RebuildKind::Renovate, target.clone(), None);
                Ok(Ok(source.rebuild(spec).await?))
            } else {
                let t = source.extend_target(target.clone()).await?;
                let spec = spec(RebuildKind::Extend, t.remote, Some(t.repo_id));
                Ok(Ok(source.rebuild(spec).await?))
            }
        }
        .await;
        let work = match tried {
            Ok(Ok(work)) => work,
            Ok(Err(reason)) => return Ok(Some(reason)),
            Err(err) => {
                return Ok(Some(format!(
                    "the seed could not be rebuilt for the {kind} pick: {err}"
                )));
            }
        };
        let c = {
            let mut sect = self.lock();
            if sect.gone(h) {
                return Ok(None);
            }
            let s = sect.sp(h);
            set(
                s,
                "work",
                serde_json::to_value(&work).unwrap_or(Value::Null),
            );
            del(s, "rework");
            self.changed_a(&mut sect, h, None)
        };
        self.changed_b(c).await;
        (self.deps().rescan)().await?;
        Ok(None)
    }

    pub(crate) async fn flow_moved(&self, h: H, at: usize, flow: Value) {
        let next = {
            let mut sect = self.lock();
            let s = sect.at(&h);
            let Some(entry) = list_at(s, "flows").get(at).cloned() else {
                return;
            };
            let own = text(s, "status");
            // an outcome on record means this flow's end was already taken in
            if self.detached() || own == "stopped" || truthy_at(&entry, "outcome") {
                return;
            }
            let fid = text(&flow, "id");
            let status = text(&flow, "status");
            // the backstop's clock: the tick parks a stage that waits too long
            if status != "waiting" {
                sect.stage_waiting.retain(|x| x.0 != fid);
            } else if !sect.stage_waiting.iter().any(|x| x.0 == fid) {
                let now = self.now();
                sect.stage_waiting.push((fid, now));
            }
            let step = cur_step(&flow);
            let workflow = text(&entry, "workflow");
            let judgment = step.and_then(|st| st.get("judgment"));
            if status == "gated" {
                if workflow == "scout" && judgment.is_some_and(|j| truthy_at(j, "rejected")) {
                    let reason = said(judgment, "reason")
                        .or_else(|| said(step, "reason"))
                        .unwrap_or("the judge turned the idea down");
                    Next::Changed(self.reject(&mut sect, &h, at, &flow, reason), true)
                } else if str_at(&flow, "parkedFor") == Some("failed") {
                    // A step's run ended in an error and the flow waits at that step.
                    // The reason says which step, what went wrong in plain words, and
                    // what a resume does, since the error alone reads as the whole
                    // stage lost. The harness's own words stay behind it as the detail.
                    let error = said(step, "reason").unwrap_or("the run failed");
                    let hint = self.deps().fail_hint.as_ref().and_then(|f| f(error));
                    let on = "A resume runs that step again, and the steps before it stand";
                    let (line, detail) = run_words(error);
                    let line = line.trim_end_matches(|c: char| c == '.' || js_ws(c));
                    let tail = match hint.filter(|x| !x.is_empty()) {
                        Some(hint) => format!("{hint}. {on}"),
                        None => on.to_string(),
                    };
                    let name = said(step, "name").unwrap_or("current");
                    let reason = format!("{workflow}'s {name} step failed: {line}. {tail}");
                    match self.park_a(&mut sect, &h, &reason, detail) {
                        Some(c) => Next::Changed(c, false),
                        None => Next::Nothing,
                    }
                } else {
                    // the flow lives on, waiting on the human: the sprout keeps its slot,
                    // so nothing is pumped. A check out of retries keeps its output's end.
                    let after =
                        step.map_or(String::new(), |st| format!(" after {}", field(st, "name")));
                    let why = said(step, "reason").unwrap_or("a gate");
                    let reason = format!("{workflow} waits{after}: {why}");
                    match self.park_a(&mut sect, &h, &reason, check_detail(step)) {
                        Some(c) => Next::Changed(c, false),
                        None => Next::Nothing,
                    }
                }
            } else if status == "working" || status == "waiting" {
                // back from a park, or on to the next step: the status follows the step in progress
                let want = status_for(&workflow, said(step, "name"));
                if own != "parked" && (own == want || !RUNNING_STATUSES.contains(&own.as_str())) {
                    return;
                }
                let s = sect.sp(&h);
                set(s, "status", want);
                del(s, "parked");
                Next::Changed(self.changed_a(&mut sect, &h, None), false)
            } else {
                self.close_entry(&mut sect, &h, at, &status, &flow);
                if status == "done" {
                    Next::Read(workflow)
                } else {
                    let error = str_at(&flow, "error").filter(|e| !e.is_empty());
                    let hint = error
                        .and_then(|e| self.deps().fail_hint.as_ref().and_then(|f| f(e)))
                        .filter(|x| !x.is_empty());
                    let words = error.map(run_words);
                    // a check that failed the flow with no retries keeps its output's end
                    let detail = words
                        .as_ref()
                        .and_then(|w| w.1.clone())
                        .or_else(|| (status == "failed").then(|| check_detail(step)).flatten());
                    let line = words.map_or(String::new(), |w| format!(": {}", w.0));
                    let hint = hint.map_or(String::new(), |x| format!(". {x}"));
                    let reason = format!("{workflow} {status}{line}{hint}");
                    match self.park_a(&mut sect, &h, &reason, detail) {
                        Some(c) => Next::Changed(c, true),
                        None => Next::Nothing,
                    }
                }
            }
        };
        match next {
            Next::Nothing => {}
            Next::Changed(c, pump) => self.after(Some(c), pump).await,
            Next::Read(workflow) => {
                let read = if workflow == "clarify" {
                    self.clarified(&h).await
                } else if workflow == "scout" {
                    self.scouted(&h).await
                } else if is_build_workflow(&workflow) {
                    self.built(&h).await
                } else {
                    let why = format!("nothing follows {workflow} yet");
                    self.park(&h, &why, true, None).await;
                    Ok(())
                };
                if let Err(err) = read {
                    let why = format!("could not read what {workflow} wrote: {err}");
                    self.park(&h, &why, true, None).await;
                }
            }
        }
    }

    /// clarify finished: its questions, its summaries, its name for the project
    async fn clarified(&self, h: &H) -> Result<(), String> {
        let seed = text(&self.snap(h), "seedPath");
        let seeds = &self.deps().seeds;
        let questions = match seeds.read(&seed, ".canopy/questions.json").await? {
            None => vec![],
            Some(raw) => match parse_questions(&raw) {
                Ok(questions) => questions,
                Err(err) => {
                    let why = format!("clarify wrote a questions.json canopy cannot read: {err}");
                    self.park(h, &why, true, None).await;
                    return Ok(());
                }
            },
        };
        if let Some(md) = seeds.read(&seed, ".canopy/inputs.md").await? {
            let mut sect = self.lock();
            let s = sect.sp(h);
            let next = with_summaries(list_at(s, "inputs"), &parse_summaries(&md));
            set(s, "inputs", Value::Array(next));
        }
        let brief = seeds.read(&seed, ".canopy/brief.md").await?;
        let (index, title) = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            if let Some(heading) = brief
                .as_deref()
                .and_then(brief_title)
                .filter(|t| !t.is_empty())
            {
                set(s, "title", heading);
            }
            let index = inputs_index(list_at(s, "inputs"))
                .map_err(|_| "the inputs hold a time canopy cannot write as a date".to_string())?;
            (index, text(s, "title"))
        };
        self.deps().store.write_index(&h.id, &index).await?;
        seeds.write(&seed, ".canopy/inputs.md", &index).await?;
        if let Err(err) = self
            .commit_files(h, SEED_FILES, &format!("clarify: {title}"))
            .await
        {
            // a link planted in the seed is refused here: the stage failed, nothing goes on
            let why = format!("could not commit clarify's files: {err}");
            self.park(h, &why, true, None).await;
            return Ok(());
        }
        let c = {
            let mut sect = self.lock();
            let now = self.now();
            let s = sect.sp(h);
            // a stop that landed while clarify's files were read and committed stays a stop
            if sprout_ended(s) {
                return Ok(());
            }
            set(s, "clarified", true);
            if !questions.is_empty() && !truthy_at(s, "reclarify") {
                let asked = serde_json::to_value(&questions).map_err(|e| e.to_string())?;
                set(s, "questions", asked);
                set(s, "questionsAt", num(now));
                set(s, "status", "clarifying");
                self.changed_a(&mut sect, h, Some("questions"))
            } else {
                // no questions, or more input came while clarify ran: on to the next stage
                set(s, "status", "queued");
                self.changed_a(&mut sect, h, None)
            }
        };
        self.after(Some(c), true).await;
        Ok(())
    }

    /// scout finished: its pick, read as untrusted and held to the limits in code
    async fn scouted(&self, h: &H) -> Result<(), String> {
        let s = self.snap(h);
        let seed = text(&s, "seedPath");
        let Some(raw) = self.deps().seeds.read(&seed, ".canopy/pick.json").await? else {
            self.park(h, "scout ended without a .canopy/pick.json", true, None)
                .await;
            return Ok(());
        };
        let pick = match parse_pick(&raw) {
            Ok(pick) => pick,
            Err(err) => {
                let why = format!("scout wrote a pick canopy cannot read: {err}");
                self.park(h, &why, true, None).await;
                return Ok(());
            }
        };
        let rels: Vec<&str> = SEED_FILES.iter().chain(SCOUT_FILES).copied().collect();
        let title = text(&self.snap(h), "title");
        if let Err(err) = self
            .commit_files(h, &rels, &format!("scout: {title}"))
            .await
        {
            let why = format!("could not commit scout's files: {err}");
            self.park(h, &why, true, None).await;
            return Ok(());
        }
        let picked = pick.to_value();
        let work = self.snap(h).get("work").cloned();
        let refused = pick_refusal(&pick)
            .or_else(|| phase_refusal(&pick))
            .or_else(|| work_refusal(work.as_ref(), &picked));
        if let Some(refused) = refused {
            self.park(h, &refused, true, None).await;
            return Ok(());
        }
        let c = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            if sprout_ended(s) {
                return Ok(());
            }
            // input that came while scout ran: clarify reads it, and scout picks again
            if !truthy_at(s, "reclarify") {
                set(s, "pick", picked);
            }
            set(s, "status", "queued");
            self.changed_a(&mut sect, h, None)
        };
        self.after(Some(c), true).await;
        Ok(())
    }

    /// a build finished: its notes committed (none on an extend's branch),
    /// then canopy's own ship or hand-off
    async fn built(&self, h: &H) -> Result<(), String> {
        let s = self.snap(h);
        let rels: Vec<&str> = SEED_FILES.iter().chain(BUILD_FILES).copied().collect();
        let head = async {
            let committed = self
                .commit_files(h, &rels, &format!("build: {}", text(&s, "title")))
                .await?;
            let s = self.snap(h);
            if s.get("work").and_then(|w| str_at(w, "kind")) == Some("extend") {
                let head = self.deps().seeds.head_of(&text(&s, "seedPath")).await?;
                return Ok::<_, String>(Some(head));
            }
            Ok(committed)
        }
        .await;
        let head = match head {
            Ok(head) => head,
            Err(err) => {
                let why = format!("could not commit the build's notes: {err}");
                self.park(h, &why, true, None).await;
                return Ok(());
            }
        };
        let c = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            // what the ship sends: the seed as accepted
            if let Some(head) = head.filter(|x| !x.is_empty()) {
                set(s, "builtHead", head);
            }
            if sprout_ended(s) {
                return Ok(());
            }
            set(s, "status", "queued");
            self.changed_a(&mut sect, h, None)
        };
        self.after(Some(c), true).await;
        Ok(())
    }

    /// the judge turned the idea down at eval: an end, not a park
    fn reject(&self, st: &mut State, h: &H, at: usize, flow: &Value, reason: &str) -> Changed {
        self.close_entry(st, h, at, "rejected", flow);
        let s = st.sp(h);
        set(s, "status", "rejected");
        set(s, "parked", reason);
        self.stop_flow(st, flow);
        self.changed_a(st, h, Some("rejected"))
    }

    /// canopy's own deploy, after build-new: never an agent's step. Each
    /// thing made is put on record as soon as it exists, so a resume or a
    /// restart makes nothing twice. A stop that lands mid-deploy cannot
    /// halt vercel, but the sprout stays stopped.
    async fn ship(&self, h: &H) {
        let s = self.snap(h);
        let Some(pick) = s.get("pick").filter(|p| truthy(Some(p))) else {
            return self
                .park(h, "nothing was picked to deploy", true, None)
                .await;
        };
        let Some(ship) = self.deps().ship.clone() else {
            return self
                .park(h, "this backend has no deploy set up", true, None)
                .await;
        };
        let host = text(pick, "host");
        if let Some(why) = ship.ready(&host) {
            return self.park(h, &why, true, None).await;
        }
        if let Err(err) = self.ship_steps(h, &*ship, &host).await {
            self.park(h, &format!("deploy: {err}"), true, None).await;
        }
    }

    async fn ship_steps(
        &self,
        h: &H,
        ship: &dyn super::IncubatorShip,
        host: &str,
    ) -> Result<(), String> {
        let s = self.snap(h);
        if !truthy_at(&s, "privateRepo") {
            let made = ship.create_repo(text(&s, "slug"), text(&s, "title"), self.claim(h, "repo"));
            let repo = made.await?;
            let c = {
                let mut sect = self.lock();
                let s = sect.sp(h);
                set(s, "privateRepo", repo);
                unask(s, "repo");
                self.changed_a(&mut sect, h, None)
            };
            self.changed_b(c).await;
        }
        let s = self.snap(h);
        if !truthy_at(&s, "vercelProject") {
            let made = ship.project(
                text(&s, "slug"),
                text(&s, "seedPath"),
                self.claim(h, "project"),
            );
            let project = made.await?;
            let c = {
                let mut sect = self.lock();
                let s = sect.sp(h);
                set(s, "vercelProject", project);
                unask(s, "project");
                self.changed_a(&mut sect, h, None)
            };
            self.changed_b(c).await;
        }
        let s = self.snap(h);
        if sprout_ended(&s) {
            return Ok(());
        }
        let vercel = text(&s, "vercelProject");
        let firebase = host == "vercel+firebase";
        if firebase && !self.firebase_made(h, ship, &vercel).await? {
            return Ok(());
        }
        // one bundle for the push and the deploy, so both send one commit,
        // and that commit is the one accepted: another seed's stage runs on
        // while this one ships
        let bundle = ship.bundle(text(&s, "seedPath")).await?;
        let sent: Result<Option<String>, String> = async {
            let s = self.snap(h);
            let head = bundle.head();
            if let Some(built) = str_at(&s, "builtHead").filter(|b| !b.is_empty() && *b != head) {
                let why = format!(
                    "{SEED_MOVED} ({}, accepted {}); resume to ship it as it is now",
                    js_slice(&head, 12),
                    js_slice(built, 12)
                );
                self.park(h, &why, true, None).await;
                return Ok(None);
            }
            bundle.push(text(&s, "privateRepo")).await?;
            let s = self.snap(h);
            if sprout_ended(&s) {
                return Ok(None);
            }
            // the rules first, so the app never runs against a database without them
            if firebase && truthy_at(&s, "firebase") {
                let project = text(s.get("firebase").unwrap_or(&Value::Null), "project");
                bundle.firebase_deploy(project).await?;
                if sprout_ended(&self.snap(h)) {
                    return Ok(None);
                }
            }
            Ok(Some(bundle.deploy(text(&s, "vercelProject")).await?))
        }
        .await;
        bundle.done().await?;
        let Some(url) = sent? else { return Ok(()) };
        if sprout_ended(&self.snap(h)) {
            return Ok(());
        }
        if !is_vercel_app_url(&url) {
            let why = format!("the deploy answered {url}, which is not a vercel.app address");
            self.park(h, &why, true, None).await;
            return Ok(());
        }
        let c = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            set(s, "url", url);
            set(s, "status", "live");
            del(s, "parked");
            self.changed_a(&mut sect, h, Some("live"))
        };
        self.after(Some(c), true).await;
        Ok(())
    }

    /// The claim for one of the two things a ship makes under a name. The
    /// name goes on the project's record before it is asked for, by a save
    /// that fails loudly: a name that is not on disk is never asked for, or
    /// a server that stops next would leave the thing made and nothing
    /// saying so, and the next try would make a second one.
    fn claim(&self, h: &H, what: &'static str) -> NameClaim {
        let asked = self
            .snap(h)
            .get("shipAsked")
            .and_then(|a| str_at(a, what))
            .map(str::to_string);
        let (me, hh) = (self.clone(), h.clone());
        NameClaim {
            asked,
            ask: Arc::new(move |name: String| {
                let (me, hh) = (me.clone(), hh.clone());
                Box::pin(async move {
                    let save = {
                        let mut sect = me.lock();
                        if me.detached() || sect.gone(&hh) {
                            return Err("the project is not on this backend any more".to_string());
                        }
                        let now = me.now();
                        let s = sect.sp(&hh);
                        let mut asked: Map<String, Value> = s
                            .get("shipAsked")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        asked.insert(what.to_string(), name.into());
                        set(s, "shipAsked", asked);
                        set(s, "updatedAt", num(now));
                        me.deps().store.save(sect.at(&hh))
                    };
                    save.await
                })
            }),
        }
    }

    /// The Firebase side of a vercel+firebase ship, each part put on record
    /// as it exists so a resume never makes it twice: the project id before
    /// the project is asked for, then the project, its Firestore, its web
    /// app and the app's config on Vercel. False when the sprout ended on
    /// the way.
    async fn firebase_made(
        &self,
        h: &H,
        ship: &dyn super::IncubatorShip,
        vercel_project: &str,
    ) -> Result<bool, String> {
        let s = self.snap(h);
        if !truthy_at(&s, "firebase") {
            let hex: String = crate::js::random_uuid()
                .replace('-', "")
                .chars()
                .take(6)
                .collect();
            let project = firebase_project_id(&text(&s, "slug"), &hex)?;
            let c = {
                let mut sect = self.lock();
                set(sect.sp(h), "firebase", json!({ "project": project }));
                self.changed_a(&mut sect, h, None)
            };
            self.changed_b(c).await;
        }
        let fb = |k: &str| self.snap(h).get("firebase").and_then(|f| f.get(k)).cloned();
        let project = fb("project")
            .and_then(|p| p.as_str().map(str::to_string))
            .unwrap_or_default();
        let done = |k: &'static str, v: Value| async move {
            let c = {
                let mut sect = self.lock();
                set(sub(sect.sp(h), "firebase"), k, v);
                self.changed_a(&mut sect, h, None)
            };
            self.changed_b(c).await;
        };
        if !truthy(fb("created").as_ref()) {
            ship.firebase_project(project.clone()).await?;
            done("created", true.into()).await;
        }
        if sprout_ended(&self.snap(h)) {
            return Ok(false);
        }
        if !truthy(fb("database").as_ref()) {
            ship.firebase_database(project.clone()).await?;
            done("database", true.into()).await;
        }
        if !truthy(fb("app").as_ref()) {
            let app = ship
                .firebase_app(project.clone(), text(&self.snap(h), "slug"))
                .await?;
            done("app", app.into()).await;
        }
        if !truthy(fb("env").as_ref()) {
            let app = fb("app")
                .and_then(|a| a.as_str().map(str::to_string))
                .unwrap_or_default();
            ship.firebase_env(project, app, vercel_project.to_string())
                .await?;
            done("env", true.into()).await;
        }
        Ok(!sprout_ended(&self.snap(h)))
    }

    /// canopy's push of an extend's branch
    async fn hand_off(&self, h: &H) {
        let s = self.snap(h);
        let work = s
            .get("work")
            .filter(|w| str_at(w, "kind") == Some("extend"))
            .cloned();
        let Some(work) = work else {
            return self
                .park(h, "there is no extend branch to hand off", true, None)
                .await;
        };
        let Some(ship) = self.deps().ship.clone() else {
            return self
                .park(h, "this backend has no deploy set up", true, None)
                .await;
        };
        let want = extend_branch(&text(&s, "slug"));
        if str_at(&work, "branch") != Some(want.as_str()) {
            let why = format!(
                "the seed's branch is {}, not {want}",
                field(&work, "branch")
            );
            return self.park(h, &why, true, None).await;
        }
        let Some(source) = self.deps().source.clone() else {
            return self
                .park(
                    h,
                    "this backend cannot resolve an extend target",
                    true,
                    None,
                )
                .await;
        };
        if let Err(err) = self.hand_off_steps(h, &*ship, &*source, &work).await {
            self.park(h, &format!("hand-off: {err}"), true, None).await;
        }
    }

    async fn hand_off_steps(
        &self,
        h: &H,
        ship: &dyn super::IncubatorShip,
        source: &dyn super::IncubatorSource,
        work: &Value,
    ) -> Result<(), String> {
        // the target asked about again at the push: still the user's, still
        // pushable, and still at the remote the seed was rebuilt from
        let target = source.extend_target(text(work, "target")).await?;
        let s = self.snap(h);
        if sprout_ended(&s) {
            return Ok(());
        }
        // one bundle, held to the commit Accept saw, as for a ship
        let bundle = ship.bundle(text(&s, "seedPath")).await?;
        let head = bundle.head();
        let to = BranchPush {
            remote: text(work, "remote"),
            want: target.remote.clone(),
            slug: text(&s, "slug"),
            base: text(work, "base"),
            head: head.clone(),
        };
        // None: nothing more to do. Some(None): the review waits for a yes.
        let pushed: Result<Option<Option<String>>, String> = async {
            let s = self.snap(h);
            if let Some(built) = str_at(&s, "builtHead").filter(|b| !b.is_empty() && *b != head) {
                let why = format!(
                    "{SEED_MOVED} ({}, accepted {}); resume to hand it off as it is now",
                    js_slice(&head, 12),
                    js_slice(built, 12)
                );
                self.park(h, &why, true, None).await;
                return Ok(None);
            }
            // the push runs CI and preview builds on the user's repo with its
            // secrets, so it waits for the user's yes to this very commit and
            // remote; anything else is shown again for a new yes
            let yes = s.get("handOff");
            let approved = yes.is_some_and(|y| {
                truthy_at(y, "approved")
                    && str_at(y, "head") == Some(head.as_str())
                    && str_at(y, "remote") == Some(target.remote.as_str())
            });
            if approved {
                return Ok(Some(Some(bundle.push_branch(to).await?)));
            }
            let mut review = bundle.branch_review(to).await?;
            let mut sect = self.lock();
            let now = self.now();
            let s = sect.sp(h);
            if sprout_ended(s) {
                return Ok(None);
            }
            set(&mut review, "at", num(now));
            set(s, "handOff", review);
            set(s, "status", "approving");
            del(s, "parked");
            Ok(Some(None))
        }
        .await;
        bundle.done().await?;
        let Some(branch) = pushed? else { return Ok(()) };
        let c = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            if sprout_ended(s) {
                return Ok(());
            }
            match branch {
                // waiting holds no slot
                None => self.changed_a(&mut sect, h, None),
                Some(branch) => {
                    set(s, "branch", branch);
                    del(s, "handOff");
                    set(s, "status", "handed-off");
                    del(s, "parked");
                    self.changed_a(&mut sect, h, Some("handed-off"))
                }
            }
        };
        self.after(Some(c), true).await;
        Ok(())
    }
}
