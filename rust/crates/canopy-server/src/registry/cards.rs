//! The registry's card map and list reconciliation (`src/server/registry.ts`).
//!
//! The broker stream and the whole-list request are separate sources of news.
//! `RegistryCards` keeps the stream's event watermark so a card heard while a
//! list is in flight wins over that list, including a tie in `seenAt`.  The
//! registry retains insertion order: updating a key does not move it,
//! while deleting and re-adding one does, matching JavaScript's `Map`.

use canopy_core::tailchan::AgentCard;
use indexmap::{IndexMap, map::Entry};
use std::collections::HashSet;

/// A card delta suitable for a `registry` event.  Empty `cards` and `gone`
/// vectors are kept explicit so the caller can omit either JSON field when it
/// serializes the event.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RegistryDelta {
    pub cards: Vec<AgentCard>,
    pub gone: Vec<String>,
}

impl RegistryDelta {
    pub(crate) fn is_empty(&self) -> bool {
        self.cards.is_empty() && self.gone.is_empty()
    }
}

/// The request timestamp and event watermark captured immediately before a
/// whole-list read starts.  Events with a sequence greater than `mark` arrived
/// after that read began and therefore take precedence over its result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RelistToken {
    asked_at: f64,
    mark: u64,
}

/// The broker's cards, in JavaScript `Map` insertion order.
#[derive(Debug, Default)]
pub(crate) struct RegistryCards {
    cards: IndexMap<String, Observed>,
    events: u64,
    listed: bool,
}

#[derive(Debug)]
struct Observed {
    card: AgentCard,
    state_since: f64,
    heard: u64,
}

impl RegistryCards {
    /// Whether at least one whole-list request has completed successfully.
    pub(crate) fn listed(&self) -> bool {
        self.listed
    }

    /// Every held card, newest heartbeat first.  Rust's stable sort preserves
    /// insertion order for equal `seenAt` values, as JavaScript's stable
    /// `Array.prototype.sort` does.
    pub(crate) fn list(&self) -> Vec<AgentCard> {
        let mut cards: Vec<AgentCard> = self
            .cards
            .values()
            .map(|entry| entry.card.clone())
            .collect();
        cards.sort_by(|a, b| {
            b.seen_at
                .partial_cmp(&a.seen_at)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        cards
    }

    /// The observed beginning of the card's current state, or `None` once the
    /// card has been removed.
    #[cfg_attr(not(test), allow(dead_code))] // Read by the sweep planner when its server routes are ported.
    pub(crate) fn state_since(&self, id: &str) -> Option<f64> {
        self.cards.get(id).map(|entry| entry.state_since)
    }

    /// Capture the two values a relist needs before starting its broker read.
    pub(crate) fn begin_relist(&self, asked_at: f64) -> RelistToken {
        RelistToken {
            asked_at,
            mark: self.events,
        }
    }

    /// Apply one broker stream event.  The event is always recorded in the
    /// watermark, even when its beat is stale and the card itself is ignored.
    /// A returned card is the one the caller should broadcast; a beat-only
    /// change updates ordering but deliberately returns `None`.
    pub(crate) fn on_event(&mut self, card: AgentCard, now: f64) -> Option<AgentCard> {
        self.events = self.events.saturating_add(1);
        self.absorb(&card, now, Some(self.events)).then_some(card)
    }

    /// Apply the successful answer to a whole-list request.  The caller must
    /// pass the token captured by [`begin_relist`] before the broker request;
    /// this is what makes a card event received during the request win over a
    /// stale list answer.
    pub(crate) fn finish_relist(
        &mut self,
        token: RelistToken,
        cards: &[AgentCard],
        now: f64,
    ) -> RegistryDelta {
        let mut changed = Vec::new();
        for card in cards {
            if self
                .cards
                .get(&card.id)
                .is_some_and(|entry| entry.heard > token.mark)
            {
                continue;
            }
            if self.absorb(card, now, None) {
                changed.push(card.clone());
            }
        }

        let ids: HashSet<&str> = cards.iter().map(|card| card.id.as_str()).collect();
        let mut gone = Vec::new();
        self.cards.retain(|id, entry| {
            let remove = !ids.contains(id.as_str())
                && entry.card.seen_at < token.asked_at
                && entry.heard <= token.mark;
            if remove {
                gone.push(id.clone());
            }
            !remove
        });
        self.listed = true;
        RegistryDelta {
            cards: changed,
            gone,
        }
    }

    fn absorb(&mut self, card: &AgentCard, now: f64, heard: Option<u64>) -> bool {
        match self.cards.entry(card.id.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(Observed {
                    card: card.clone(),
                    state_since: now,
                    heard: heard.unwrap_or_default(),
                });
                true
            }
            Entry::Occupied(mut slot) => {
                let entry = slot.get_mut();
                if let Some(mark) = heard {
                    entry.heard = mark;
                }
                if entry.card.seen_at > card.seen_at {
                    return false;
                }
                entry.card.seen_at = card.seen_at;
                if entry.card == *card {
                    return false;
                }
                if entry.card.state != card.state {
                    entry.state_since = now;
                }
                entry.card.clone_from(card);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::{
        agentstatus::AgentState,
        tailchan::{AgentCanopy, AgentCard, AgentOrigin, AgentWhere},
    };

    fn card(id: &str, state: AgentState, seen_at: f64) -> AgentCard {
        AgentCard {
            id: id.into(),
            handle: format!("{id}-handle"),
            node: "mini".into(),
            harness: "claude".into(),
            session: Some(id.into()),
            origin: AgentOrigin::CanopyShell,
            cwd: "/dev/app".into(),
            repo: Some("https://github.com/me/app".into()),
            branch: Some("main".into()),
            model: Some("opus".into()),
            mode: Some("default".into()),
            state,
            waiting: None,
            caps: vec!["os:linux".into()],
            offers: vec![],
            notify_idle: false,
            where_: AgentWhere {
                os: "linux".into(),
                container: true,
                pid: Some(41.0),
                term: None,
                canopy: Some(AgentCanopy {
                    backend: "mini".into(),
                    term: Some("0123".into()),
                    run: None,
                }),
            },
            transcript: None,
            started_at: 1_000.0,
            seen_at,
            ended_at: None,
        }
    }

    fn ids(cards: &[AgentCard]) -> Vec<&str> {
        cards.iter().map(|card| card.id.as_str()).collect()
    }

    #[test]
    fn list_is_newest_first_and_ties_keep_map_insertion_order() {
        let mut map = RegistryCards::default();
        map.on_event(card("a", AgentState::Idle, 2_000.0), 10.0);
        map.on_event(card("b", AgentState::Idle, 3_000.0), 11.0);
        map.on_event(card("c", AgentState::Idle, 3_000.0), 12.0);
        assert_eq!(ids(&map.list()), ["b", "c", "a"]);

        // Updating a key does not move it in Map order; the newer heartbeat
        // moves it in the sorted view instead.
        map.on_event(card("a", AgentState::Idle, 4_000.0), 13.0);
        assert_eq!(ids(&map.list()), ["a", "b", "c"]);
        map.on_event(card("b", AgentState::Idle, 4_000.0), 14.0);
        assert_eq!(ids(&map.list()), ["a", "b", "c"]);
    }

    #[test]
    fn state_since_changes_only_on_a_newer_state_and_older_events_do_not_reset_it() {
        let mut map = RegistryCards::default();
        map.on_event(card("outside", AgentState::Idle, 1_000.0), 100.0);
        assert_eq!(map.state_since("outside"), Some(100.0));

        map.on_event(card("outside", AgentState::Idle, 2_000.0), 200.0);
        assert_eq!(map.state_since("outside"), Some(100.0));
        map.on_event(card("outside", AgentState::Working, 3_000.0), 300.0);
        assert_eq!(map.state_since("outside"), Some(300.0));
        map.on_event(card("outside", AgentState::Idle, 4_000.0), 400.0);
        assert_eq!(map.state_since("outside"), Some(400.0));

        // This working event is older than the current idle heartbeat.
        assert_eq!(
            map.on_event(card("outside", AgentState::Working, 3_000.0), 500.0),
            None
        );
        assert_eq!(map.state_since("outside"), Some(400.0));
        assert_eq!(map.list()[0].state, AgentState::Idle);
    }

    #[test]
    fn a_older_event_is_heard_but_does_not_replace_the_listed_card() {
        let mut map = RegistryCards::default();
        let token = map.begin_relist(2_100.0);
        map.finish_relist(token, &[card("s1", AgentState::Waiting, 2_000.0)], 50.0);
        assert!(map.listed());

        assert_eq!(
            map.on_event(card("s1", AgentState::Working, 1.0), 60.0),
            None
        );
        assert_eq!(map.list()[0].state, AgentState::Waiting);
    }

    #[test]
    fn relist_drops_swept_cards_and_heartbeat_only_changes_do_not_broadcast() {
        let mut map = RegistryCards::default();
        let token = map.begin_relist(2_100.0);
        map.finish_relist(
            token,
            &[
                card("s1", AgentState::Waiting, 2_000.0),
                card("old", AgentState::Ended, 1_500.0),
            ],
            50.0,
        );
        let token = map.begin_relist(10_000.0);
        let delta = map.finish_relist(token, &[card("s1", AgentState::Waiting, 9_000.0)], 60.0);
        assert!(delta.cards.is_empty());
        assert_eq!(delta.gone, ["old"]);
        assert_eq!(map.list()[0].seen_at, 9_000.0);
        assert_eq!(map.state_since("old"), None);
    }

    #[test]
    fn events_received_during_a_list_win_even_on_a_tied_beat() {
        let mut map = RegistryCards::default();
        let token = map.begin_relist(6_000.0);
        let idle = card("r", AgentState::Idle, 5_000.0);
        let lost = card("r", AgentState::Lost, 5_000.0);
        let fresh = card("new", AgentState::Working, 5_000.0);
        assert_eq!(map.on_event(lost, 100.0).unwrap().state, AgentState::Lost);
        assert_eq!(map.on_event(fresh, 101.0).unwrap().id, "new");

        // The list read still has the old idle card at the exact same beat.
        let delta = map.finish_relist(token, &[idle], 102.0);
        assert!(delta.is_empty());
        assert_eq!(
            map.list().iter().find(|c| c.id == "r").unwrap().state,
            AgentState::Lost
        );
        assert!(map.list().iter().any(|c| c.id == "new"));
    }

    #[test]
    fn a_later_relist_can_replace_the_event_state() {
        let mut map = RegistryCards::default();
        let token = map.begin_relist(6_000.0);
        map.on_event(card("r", AgentState::Lost, 5_000.0), 100.0);
        map.finish_relist(token, &[card("r", AgentState::Idle, 5_000.0)], 101.0);
        let token = map.begin_relist(7_000.0);
        let delta = map.finish_relist(token, &[card("r", AgentState::Ended, 6_000.0)], 102.0);
        assert_eq!(ids(&delta.cards), ["r"]);
        assert_eq!(map.list()[0].state, AgentState::Ended);
    }

    #[test]
    fn failed_relist_leaves_last_good_cards_and_listed_state_unchanged() {
        let mut map = RegistryCards::default();
        assert!(!map.listed());
        let token = map.begin_relist(100.0);
        map.finish_relist(token, &[card("a", AgentState::Idle, 99.0)], 1.0);
        assert!(map.listed());
        let before = map.list();
        let _failed = map.begin_relist(200.0);
        assert_eq!(map.list(), before);
        assert!(map.listed());
    }
}
