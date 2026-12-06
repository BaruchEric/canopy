//! Open terminal and event streams follow the caller token that opened them.
use canopy_auth::CallerBook;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;

#[derive(Default)]
pub struct CallerStreams(Mutex<HashMap<String, Weak<watch::Sender<bool>>>>);

#[derive(Clone, Default)]
pub struct Subscription(Option<Arc<watch::Sender<bool>>>);

impl CallerStreams {
    pub fn subscribe(&self, book: &CallerBook, caller: Option<&str>) -> Subscription {
        let Some(id) = caller else {
            return Subscription::default();
        };
        let mut streams = self.0.lock().unwrap();
        streams.retain(|_, stream| stream.strong_count() > 0);
        let signal = streams.get(id).and_then(Weak::upgrade).unwrap_or_else(|| {
            let signal = Arc::new(watch::channel(false).0);
            streams.insert(id.into(), Arc::downgrade(&signal));
            signal
        });
        // A revoke may already have run between the request gate and upgrade.
        if book.by_id(id).is_none() {
            signal.send_replace(true);
        }
        Subscription(Some(signal))
    }

    pub fn revoke(&self, ids: &[String]) {
        let mut streams = self.0.lock().unwrap();
        for id in ids {
            if let Some(signal) = streams.remove(id).and_then(|w| w.upgrade()) {
                signal.send_replace(true);
            }
        }
    }
}

impl Subscription {
    pub fn revoked(&self) -> bool {
        self.0.as_ref().is_some_and(|signal| *signal.borrow())
    }

    pub async fn closed(&self) {
        if let Some(signal) = &self.0 {
            let mut receiver = signal.subscribe();
            let _ = receiver.wait_for(|revoked| *revoked).await;
        } else {
            std::future::pending().await
        }
    }
}
