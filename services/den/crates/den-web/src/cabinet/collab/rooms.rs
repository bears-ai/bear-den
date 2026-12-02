//! Process-local fan-out of accepted updates between the connections editing one page.
//!
//! Rooms hold no document state: every connection rebuilds its own replica from Postgres, which
//! stays canonical, so a restart or a dropped room loses nothing (single-Den-instance assumption,
//! ADR-0057). A slow connection that lags the channel is closed and resyncs from the database.

use den_cabinet::CabinetItemRef;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;
use uuid::Uuid;

const ROOM_BACKLOG: usize = 256;

/// Identifies a connection so it can skip its own relayed updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PeerId(Uuid);

impl PeerId {
    pub(super) fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

#[derive(Debug, Clone)]
pub(super) struct Relay {
    pub from: PeerId,
    pub update: Arc<[u8]>,
}

#[derive(Clone, Default)]
pub struct Rooms(Arc<Mutex<HashMap<CabinetItemRef, broadcast::Sender<Relay>>>>);

impl Rooms {
    pub(super) fn join(
        &self,
        page: &CabinetItemRef,
    ) -> (broadcast::Sender<Relay>, broadcast::Receiver<Relay>) {
        let mut rooms = self.0.lock().expect("rooms lock");
        let sender = rooms
            .entry(page.clone())
            .or_insert_with(|| broadcast::channel(ROOM_BACKLOG).0)
            .clone();
        let receiver = sender.subscribe();
        (sender, receiver)
    }

    /// Drop the room once its last connection leaves.
    pub(super) fn leave(&self, page: &CabinetItemRef) {
        let mut rooms = self.0.lock().expect("rooms lock");
        if rooms
            .get(page)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            rooms.remove(page);
        }
    }

    #[cfg(test)]
    pub(super) fn open_rooms(&self) -> usize {
        self.0.lock().expect("rooms lock").len()
    }
}
