//! Every change to a sprout (`changed`), a park, and the vault note.

use super::{BoxFut, Chain, H, Incubator, State, del, om, set, text};
use crate::js::{list_at, num, str_at, truthy, truthy_at};
use crate::jsjson::stringify_compact;
use crate::retro::{PARKS_KEPT, end_retro_due};
use crate::sprout::{one_line, sprout_ended};
use crate::sproutnote::{
    daily_line, daily_note_head, daily_note_path, is_daily_event, note_elsewhere, note_legacy,
    note_mark, note_path_of, sprout_note, sprout_note_path, take_daily,
};
use crate::vault::NoteOwner;
use futures_util::FutureExt;
use serde_json::{Map, Value, json};

/// What `changed` leaves to await once its section ends: the save it
/// started, then the broadcast and the vault note.
pub(crate) struct Changed {
    h: H,
    event: Option<&'static str>,
    save: Option<BoxFut<Result<(), String>>>,
}

/// `[s.noteRev, s.noteMoved, s.vault]` as JSON, to tell whether a vault
/// write changed what the record says of the note
fn note_state(s: &Value) -> String {
    let part = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
    stringify_compact(&json!([part("noteRev"), part("noteMoved"), part("vault")]))
}

/// `.replace(/\.md$/, "")`
fn no_md(path: &str) -> &str {
    path.strip_suffix(".md").unwrap_or(path)
}

fn vault_of(s: &Value) -> Map<String, Value> {
    s.get("vault")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

impl Incubator {
    /// an ended sprout's retro, marked at the transition
    fn end_retro(&self, st: &mut State, h: &H) {
        let s = st.at(h);
        if s.get("retro").and_then(|r| str_at(r, "state")) == Some("running") || !end_retro_due(s) {
            return;
        }
        let flows = list_at(s, "flows").len();
        let r = json!({ "for": "end", "state": "due", "at": num(self.now()), "flowsSeen": flows, "tries": 0 });
        st.retro_new(h, r);
    }

    /// `changed`, up to its first await: the time, an end's retro, and the
    /// save started with the record as it is now.
    pub(crate) fn changed_a(&self, st: &mut State, h: &H, event: Option<&'static str>) -> Changed {
        set(st.sp(h), "updatedAt", num(self.now()));
        // the three ends are told here, each once: its retro comes due with it
        if matches!(event, Some("live" | "handed-off" | "rejected" | "stopped")) {
            self.end_retro(st, h);
        }
        let save = if self.detached() || st.gone(h) {
            None
        } else {
            Some(self.deps().store.save(st.at(h)))
        };
        Changed {
            h: h.clone(),
            event,
            save,
        }
    }

    /// the rest of `changed`: the save awaited, then the broadcast and the note
    pub(crate) async fn changed_b(&self, c: Changed) {
        let Some(save) = c.save else { return };
        if let Err(err) = save.await {
            self.log(&format!("could not save {}: {err}", c.h.id));
        }
        let mut sect = self.lock();
        (self.deps().on_change)(sect.at(&c.h));
        self.note(&mut sect, &c.h, c.event);
    }

    pub(crate) async fn changed(&self, h: &H, event: Option<&'static str>) {
        let c = {
            let mut sect = self.lock();
            self.changed_a(&mut sect, h, event)
        };
        self.changed_b(c).await;
    }

    /// `park`, up to its first await. None when the sprout has ended.
    pub(crate) fn park_a(
        &self,
        st: &mut State,
        h: &H,
        reason: &str,
        detail: Option<String>,
    ) -> Option<Changed> {
        if sprout_ended(st.at(h)) {
            return None;
        }
        let at = self.now();
        let s = st.sp(h);
        set(s, "status", "parked");
        set(s, "parked", reason);
        set(s, "parkedAt", num(at));
        let mut park = Map::new();
        park.insert("at".into(), num(at));
        park.insert("reason".into(), one_line(reason, 500).into());
        if let Some(detail) = detail.filter(|d| !d.is_empty()) {
            park.insert("detail".into(), detail.into());
        }
        let mut parks = list_at(s, "parks").to_vec();
        parks.push(Value::Object(park));
        let from = parks.len().saturating_sub(PARKS_KEPT);
        set(s, "parks", Value::Array(parks.split_off(from)));
        Some(self.changed_a(st, h, Some("parked")))
    }

    /// `pump` false for a gate: its flow still holds the slot. `detail` is
    /// what stands behind the reason, kept on the park's record for the
    /// sheet and the retro.
    pub(crate) async fn park(&self, h: &H, reason: &str, pump: bool, detail: Option<String>) {
        let c = {
            let mut sect = self.lock();
            self.park_a(&mut sect, h, reason, detail)
        };
        let Some(c) = c else { return };
        self.changed_b(c).await;
        if pump {
            self.pump();
        }
    }

    /// The vault note, rewritten; a daily line for a start, a park or an
    /// end, unless it equals the last one that day (`take_daily`). A write
    /// that fails is owed on the record (`vault`), so the next change or
    /// the tick tries it again, a restart included; the day's lines go in
    /// the order they came.
    pub(crate) fn note(&self, st: &mut State, h: &H, event: Option<&'static str>) {
        let Some(notes) = self.deps().notes.clone() else {
            return;
        };
        let snap = st.at(h).clone();
        // taken now, in the order the changes came, and on record only once the write below saves it
        let mut took = false;
        if let Some(event) = event.filter(|e| is_daily_event(e)) {
            let day = self.now();
            let line = json!({ "path": daily_note_path(day), "line": daily_line(&snap, event), "head": daily_note_head(day) });
            if let Some(taken) = take_daily(snap.get("vault"), &line) {
                set(st.sp(h), "vault", taken);
                took = true;
            }
        }
        let id = h.id.to_string();
        let prev = st.note_chain.get(&id).cloned();
        let me = self.clone();
        let hh = h.clone();
        let slug = text(&snap, "slug");
        let next: Chain = (Box::pin(async move {
            if let Some(prev) = prev {
                prev.await;
            }
            if let Err(err) = me.note_write(&hh, snap, took, notes).await {
                me.log(&format!("the vault note for {slug} was not written ({err}); it is tried again at the next change or the tick"));
            }
        }) as BoxFut<()>)
            .shared();
        st.note_chain.insert(id, next.clone());
        self.track(next);
    }

    async fn note_write(
        &self,
        h: &H,
        mut snap: Value,
        took: bool,
        notes: std::sync::Arc<dyn super::NoteSink>,
    ) -> Result<(), String> {
        let was = note_state(self.lock().at(h));
        let mut failed: Option<String> = None;
        let seed = text(&snap, "seedPath");
        // a refused read (a planted link) leaves intent out rather than the whole note
        let intent = if truthy_at(&snap, "prepared") {
            let read = self.deps().seeds.read(&seed, ".canopy/intent.md");
            read.await.unwrap_or(None)
        } else {
            None
        };
        let retro = if snap.get("retro").and_then(|r| str_at(r, "state")) == Some("done") {
            let read = self.deps().seeds.read(&seed, ".canopy/retro.md");
            read.await.unwrap_or(None)
        } else {
            None
        };
        // another backend's note on the same slug is left alone: the note
        // moves to the sprout's own path, and stays there
        let put = {
            let sect = self.lock();
            let s = sect.at(h);
            let owner = NoteOwner {
                mark: note_mark(s),
                elsewhere: note_elsewhere(s),
                legacy: note_legacy(s),
            };
            let rev = str_at(s, "noteRev").map(str::to_string);
            let body = sprout_note(&snap, intent.as_deref(), retro.as_deref());
            notes.put(note_path_of(s), body, rev, owner)
        };
        match put.await {
            Ok(put) => {
                let mut sect = self.lock();
                let s = sect.sp(h);
                if put.path != note_path_of(s) {
                    set(s, "noteMoved", true);
                    set(&mut snap, "noteMoved", true);
                    // the revision was the old path's
                    if put.rev.as_deref().is_none_or(str::is_empty) {
                        del(s, "noteRev");
                    }
                }
                if let Some(rev) = put.rev.filter(|r| !r.is_empty()) {
                    set(s, "noteRev", rev);
                }
                if truthy(s.get("vault").and_then(|v| v.get("noteOwed"))) {
                    let mut vault = vault_of(s);
                    vault.shift_remove("noteOwed");
                    set(s, "vault", vault);
                }
            }
            Err(err) => {
                failed = Some(err);
                let mut sect = self.lock();
                let s = sect.sp(h);
                let mut vault = vault_of(s);
                vault.insert("noteOwed".into(), true.into());
                set(s, "vault", vault);
            }
        }
        // the lines owed, oldest first; one that fails keeps its place for the
        // next try. Each is taken off by itself, since a change while the
        // append runs may add one behind it. A line taken before the note
        // moved links to where the note is now.
        loop {
            let (sent, append) = {
                let sect = self.lock();
                let s = sect.at(h);
                let owed = s.get("vault").map(|v| list_at(v, "owed")).unwrap_or(&[]);
                let Some(l) = owed.first().filter(|l| truthy(Some(l))) else {
                    break;
                };
                let slug_link = format!("[[{}|", no_md(&sprout_note_path(&text(s, "slug"))));
                let own_link = format!("[[{}|", no_md(&note_path_of(s)));
                let line = text(l, "line");
                let line = if truthy_at(s, "noteMoved") {
                    line.replacen(&slug_link, &own_link, 1)
                } else {
                    line
                };
                (
                    l.clone(),
                    notes.append(text(l, "path"), line, text(l, "head")),
                )
            };
            if let Err(err) = append.await {
                failed.get_or_insert(err);
                break;
            }
            let mut sect = self.lock();
            let s = sect.sp(h);
            let mut vault = vault_of(s);
            let mut owed = list_at(&Value::Object(vault.clone()), "owed").to_vec();
            // the line sent, unless the cap on the lines owed dropped it meanwhile
            if owed.first() == Some(&sent) {
                owed.remove(0);
            }
            vault.insert("owed".into(), Value::Array(owed));
            set(s, "vault", vault);
        }
        let save = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            let none_owed = s
                .get("vault")
                .and_then(|v| v.get("owed"))
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty);
            if none_owed {
                let mut vault = vault_of(s);
                vault.shift_remove("owed");
                set(s, "vault", vault);
            }
            let moved = took || note_state(sect.at(h)) != was;
            if moved && !self.detached() && !sect.gone(h) {
                Some(self.deps().store.save(sect.at(h)))
            } else {
                None
            }
        };
        if let Some(save) = save {
            save.await?;
        }
        match failed {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// `om` for a nested object that may be missing: `s[k]` as an object to change
pub(crate) fn sub<'a>(s: &'a mut Value, k: &str) -> &'a mut Value {
    let m = om(s);
    if !m.get(k).is_some_and(Value::is_object) {
        m.insert(k.to_string(), Value::Object(Map::new()));
    }
    m.get_mut(k).expect("the key was just set")
}
