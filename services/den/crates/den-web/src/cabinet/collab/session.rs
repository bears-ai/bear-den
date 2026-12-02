//! One WebSocket connection editing one page.
//!
//! The connection owns a private replica rebuilt from Postgres. Every inbound update is
//! authorized and persisted (`collab::append_update`) before it is applied or relayed, so a
//! crash can lose nothing a peer has seen. Authority is re-checked on every write and on a timer.

use super::{
    rooms::{PeerId, Relay, Rooms},
    wire::{ClientControl, CloseReason, ServerControl},
};
use axum::extract::ws::{Message, WebSocket};
use den_cabinet::{ActorScope, CabinetError, CabinetItemRef};
use den_cabinet_collab::{
    protocol::{self, Frame},
    CollabDoc,
};
use den_service::cabinet::collab::{self, OpenDocument};
use sqlx::PgPool;
use std::{future::pending, sync::Arc, time::Duration};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time::{interval_at, sleep_until, Instant, Interval},
};

/// Quiet period after the last edit before live changes are folded into a version.
const IDLE_CHECKPOINT: Duration = Duration::from_secs(5);
/// How often an open connection re-checks that it may still read/write this page.
const REAUTHORIZE: Duration = Duration::from_secs(30);
/// Write frames per second one connection may send.
const MAX_WRITES_PER_SECOND: u32 = 200;

enum Exit {
    /// The peer went away; nothing to say.
    Peer,
    Server(CloseReason),
}

impl From<CloseReason> for Exit {
    fn from(reason: CloseReason) -> Self {
        Self::Server(reason)
    }
}

/// Why an append was refused, from current state rather than from error text.
async fn refusal(
    pool: &PgPool,
    scope: &ActorScope,
    page: &CabinetItemRef,
    epoch: i32,
) -> CloseReason {
    match collab::access(pool, scope, page).await {
        Err(CabinetError::NotFound | CabinetError::NotAuthorized) => CloseReason::Denied,
        Ok(access) if access.epoch != epoch => CloseReason::Reset,
        Ok(access) if !access.can_write => CloseReason::Denied,
        // Authorized and current, so the update itself was oversize or malformed.
        _ => CloseReason::Malformed,
    }
}

struct WriteLimiter {
    window: Instant,
    count: u32,
}

impl WriteLimiter {
    fn admit(&mut self) -> bool {
        if self.window.elapsed() >= Duration::from_secs(1) {
            self.window = Instant::now();
            self.count = 0;
        }
        self.count += 1;
        self.count <= MAX_WRITES_PER_SECOND
    }
}

pub(super) struct Session {
    socket: WebSocket,
    pool: PgPool,
    rooms: Rooms,
    scope: ActorScope,
    page: CabinetItemRef,
    doc: CollabDoc,
    opened: OpenDocument,
    me: PeerId,
    relay: broadcast::Sender<Relay>,
    reauth: Interval,
    idle_deadline: Option<Instant>,
    limiter: WriteLimiter,
}

impl Session {
    pub(super) async fn run(
        socket: WebSocket,
        pool: PgPool,
        rooms: Rooms,
        scope: ActorScope,
        page: CabinetItemRef,
        opened: OpenDocument,
    ) {
        let snapshot = std::iter::once(opened.snapshot.as_slice());
        let log = opened.updates.iter().map(Vec::as_slice);
        let Ok(doc) = CollabDoc::restore(snapshot.chain(log)) else {
            tracing::error!(
                page = page.as_str(),
                "stored collaborative document is unreadable"
            );
            return;
        };
        let (relay, mut inbox) = rooms.join(&page);
        let mut session = Self {
            socket,
            pool,
            rooms,
            scope,
            page,
            doc,
            opened,
            me: PeerId::new(),
            relay,
            reauth: interval_at(Instant::now() + REAUTHORIZE, REAUTHORIZE),
            idle_deadline: None,
            limiter: WriteLimiter {
                window: Instant::now(),
                count: 0,
            },
        };
        let exit = session.pump(&mut inbox).await;
        drop(inbox);
        session.rooms.leave(&session.page);
        if let Exit::Server(reason) = exit {
            let _ = session.socket.send(reason.frame()).await;
        }
        if session.idle_deadline.is_some() {
            session.checkpoint_quietly().await;
        }
    }

    async fn pump(&mut self, inbox: &mut broadcast::Receiver<Relay>) -> Exit {
        if let Err(exit) = self.greet().await {
            return exit;
        }
        loop {
            if let Err(exit) = self.step(inbox).await {
                return exit;
            }
        }
    }

    async fn greet(&mut self) -> Result<(), Exit> {
        self.send(ServerControl::hello(&self.opened).message())
            .await?;
        self.send(Message::Binary(protocol::sync_step1(&self.doc).into()))
            .await
    }

    async fn step(&mut self, inbox: &mut broadcast::Receiver<Relay>) -> Result<(), Exit> {
        let deadline = self.idle_deadline;
        tokio::select! {
            incoming = self.socket.recv() => self.on_socket(incoming).await,
            relayed = inbox.recv() => self.on_relay(relayed).await,
            _ = self.reauth.tick() => self.on_reauthorize().await,
            () = async {
                match deadline {
                    Some(at) => sleep_until(at).await,
                    None => pending().await,
                }
            } => {
                self.checkpoint_quietly().await;
                Ok(())
            }
        }
    }

    async fn send(&mut self, message: Message) -> Result<(), Exit> {
        self.socket.send(message).await.map_err(|_| Exit::Peer)
    }

    async fn on_socket(
        &mut self,
        incoming: Option<Result<Message, axum::Error>>,
    ) -> Result<(), Exit> {
        match incoming {
            None | Some(Err(_) | Ok(Message::Close(_))) => Err(Exit::Peer),
            Some(Ok(Message::Binary(bytes))) => self.on_frame(&bytes).await,
            Some(Ok(Message::Text(text))) => self.on_control(text.as_str()).await,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(()),
        }
    }

    async fn on_frame(&mut self, bytes: &[u8]) -> Result<(), Exit> {
        match protocol::decode(bytes).map_err(|_| CloseReason::Malformed)? {
            Frame::SyncStep1(state_vector) => {
                let reply = protocol::sync_step2(&self.doc, &state_vector)
                    .map_err(|_| CloseReason::Malformed)?;
                self.send(Message::Binary(reply.into())).await
            }
            Frame::SyncStep2(update) | Frame::Update(update) => self.on_write(update).await,
            Frame::Ignored => Ok(()),
        }
    }

    async fn on_write(&mut self, update: Vec<u8>) -> Result<(), Exit> {
        // Clients answer our sync step 1 even with nothing to add; viewers do too.
        if CollabDoc::is_empty_update(&update).map_err(|_| CloseReason::Malformed)? {
            return Ok(());
        }
        if !self.opened.can_write {
            return Err(CloseReason::Denied.into());
        }
        if !self.limiter.admit() {
            return Err(CloseReason::Overloaded.into());
        }
        if collab::append_update(
            &self.pool,
            &self.scope,
            &self.page,
            self.opened.epoch,
            &update,
        )
        .await
        .is_err()
        {
            return Err(
                refusal(&self.pool, &self.scope, &self.page, self.opened.epoch)
                    .await
                    .into(),
            );
        }
        self.doc
            .apply_update(&update)
            .map_err(|_| CloseReason::Malformed)?;
        // Nobody listening is fine; the update is already durable.
        let _ = self.relay.send(Relay {
            from: self.me,
            update: Arc::from(update),
        });
        self.idle_deadline = Some(Instant::now() + IDLE_CHECKPOINT);
        Ok(())
    }

    async fn on_control(&mut self, text: &str) -> Result<(), Exit> {
        match serde_json::from_str(text).map_err(|_| CloseReason::Malformed)? {
            ClientControl::Save => {
                let outcome = collab::checkpoint(&self.pool, &self.scope, &self.page)
                    .await
                    .map_err(|_| CloseReason::Denied)?;
                self.idle_deadline = None;
                self.send(ServerControl::saved(outcome).message()).await
            }
        }
    }

    async fn on_relay(&mut self, relayed: Result<Relay, RecvError>) -> Result<(), Exit> {
        match relayed {
            Ok(relay) if relay.from == self.me => Ok(()),
            Ok(relay) => {
                self.doc
                    .apply_update(&relay.update)
                    .map_err(|_| CloseReason::Malformed)?;
                self.send(Message::Binary(
                    protocol::update_frame(relay.update.to_vec()).into(),
                ))
                .await
            }
            // Lagged: resync from Postgres by reconnecting.
            Err(_) => Err(CloseReason::Overloaded.into()),
        }
    }

    async fn on_reauthorize(&mut self) -> Result<(), Exit> {
        match collab::access(&self.pool, &self.scope, &self.page).await {
            Ok(access)
                if access.epoch == self.opened.epoch
                    && access.can_write == self.opened.can_write =>
            {
                Ok(())
            }
            // Reconnecting yields a fresh Hello with the new epoch or authority.
            Ok(_) => Err(CloseReason::Reset.into()),
            Err(_) => Err(CloseReason::Denied.into()),
        }
    }

    async fn checkpoint_quietly(&mut self) {
        self.idle_deadline = None;
        if let Err(error) = collab::checkpoint_idle(&self.pool, &self.page).await {
            tracing::warn!(page = self.page.as_str(), %error, "idle checkpoint failed");
        }
    }
}
