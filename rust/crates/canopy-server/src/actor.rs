//! Who a request is being handled for (`src/server/actor.ts`, FR-074): the
//! person, by id, and the kind of caller they came through. The gate sets it
//! around a request so the places that mint a token or start a run in
//! someone's name read it here instead of threading a caller through every
//! signature between.
//!
//! Uses `tokio::task_local!` as the async-context equivalent of Node's
//! `AsyncLocalStorage<Actor>`.

use canopy_auth::{Caller, CallerKind};
use canopy_core::people::OWNER_ID;
use std::future::Future;

/// Who a request is being handled for (`Actor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// the person's id
    pub person: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub kind: CallerKind,
}

impl Actor {
    /// Derive the actor for a request's caller (`actorOf` in `server/index.ts`).
    pub fn from_caller(caller: Option<&Caller>) -> Self {
        Self {
            person: caller
                .and_then(|c| c.user.clone())
                .unwrap_or_else(|| OWNER_ID.to_string()),
            kind: caller.map_or(CallerKind::None, |c| c.kind),
        }
    }
}

tokio::task_local! {
    static STORE: Actor;
}

/// Run an async future with `who` as the current task's actor (`asActor`).
pub async fn as_actor<F>(who: Actor, fut: F) -> F::Output
where
    F: Future,
{
    STORE.scope(who, fut).await
}

/// Run a synchronous closure with `who` as the current task's actor.
#[cfg_attr(not(test), allow(dead_code))]
pub fn as_actor_sync<T>(who: Actor, f: impl FnOnce() -> T) -> T {
    STORE.sync_scope(who, f)
}

/// The current task's actor, if inside `as_actor` (`actor`).
pub fn actor() -> Option<Actor> {
    STORE.try_with(Clone::clone).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn actor_is_none_outside_scope_and_preserved_across_awaits() {
        assert_eq!(actor(), None);
        let who = Actor {
            person: "p-aaaaaaaa".into(),
            kind: CallerKind::Page,
        };
        let got = as_actor(who.clone(), async {
            tokio::task::yield_now().await;
            actor()
        })
        .await;
        assert_eq!(got, Some(who));
        assert_eq!(actor(), None);
    }

    #[tokio::test]
    async fn nested_as_actor_restores_outer_actor() {
        let outer = Actor {
            person: OWNER_ID.into(),
            kind: CallerKind::Cli,
        };
        let inner = Actor {
            person: "p-bbbbbbbb".into(),
            kind: CallerKind::Shell,
        };
        as_actor(outer.clone(), async {
            assert_eq!(actor(), Some(outer.clone()));
            let nested = as_actor(inner.clone(), async { actor() }).await;
            assert_eq!(nested, Some(inner));
            assert_eq!(actor(), Some(outer));
        })
        .await;
    }

    #[test]
    fn sync_scope_and_from_caller_default_to_owner_and_none_kind() {
        assert_eq!(
            Actor::from_caller(None),
            Actor {
                person: OWNER_ID.into(),
                kind: CallerKind::None,
            }
        );
        let caller = Caller {
            id: "c1".into(),
            kind: CallerKind::Page,
            label: "Mac".into(),
            created: 0,
            used: 0,
            term: None,
            run: None,
            user: Some("p-cccccccc".into()),
        };
        let derived = Actor::from_caller(Some(&caller));
        assert_eq!(
            derived,
            Actor {
                person: "p-cccccccc".into(),
                kind: CallerKind::Page,
            }
        );
        let inside = as_actor_sync(derived.clone(), actor);
        assert_eq!(inside, Some(derived));
        assert_eq!(actor(), None);
    }
}
