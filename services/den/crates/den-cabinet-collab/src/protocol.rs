//! y-websocket sync framing, typed so callers never touch raw message bytes.
//!
//! Only the document-sync sub-protocol is handled. Awareness (presence) frames are
//! decoded as [`Frame::Ignored`]: Cabinet shows no cursors or presence in v1.

use crate::{doc::CollabDoc, error::CollabError};
use yrs::{
    sync::{Message, SyncMessage},
    updates::{decoder::Decode, encoder::Encode},
};

/// A decoded inbound frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// The peer's state vector; answer with [`sync_step2`].
    SyncStep1(Vec<u8>),
    /// Missing updates sent in reply to our step 1. Writes: authorize before applying.
    SyncStep2(Vec<u8>),
    /// An incremental update. Writes: authorize before applying.
    Update(Vec<u8>),
    /// Awareness, auth or query frames; deliberately not supported.
    Ignored,
}

impl Frame {
    /// Whether applying this frame mutates the document (and therefore needs write authority).
    #[must_use]
    pub fn is_write(&self) -> bool {
        matches!(self, Self::SyncStep2(_) | Self::Update(_))
    }
}

/// # Errors
/// Fails on frames that are not valid y-protocol messages.
pub fn decode(bytes: &[u8]) -> Result<Frame, CollabError> {
    match Message::decode_v1(bytes)
        .map_err(|error| CollabError::MalformedFrame(error.to_string()))?
    {
        Message::Sync(SyncMessage::SyncStep1(state_vector)) => {
            Ok(Frame::SyncStep1(state_vector.encode_v1()))
        }
        Message::Sync(SyncMessage::SyncStep2(update)) => Ok(Frame::SyncStep2(update)),
        Message::Sync(SyncMessage::Update(update)) => Ok(Frame::Update(update)),
        _ => Ok(Frame::Ignored),
    }
}

/// Our opening frame: tells the peer what we already have.
#[must_use]
pub fn sync_step1(doc: &CollabDoc) -> Vec<u8> {
    let state_vector = yrs::StateVector::decode_v1(&doc.state_vector())
        .expect("state vector we just encoded must decode");
    Message::Sync(SyncMessage::SyncStep1(state_vector)).encode_v1()
}

/// Reply to a peer's step 1.
///
/// # Errors
/// Fails if the peer's state vector is malformed.
pub fn sync_step2(doc: &CollabDoc, peer_state_vector: &[u8]) -> Result<Vec<u8>, CollabError> {
    Ok(Message::Sync(SyncMessage::SyncStep2(doc.diff_since(peer_state_vector)?)).encode_v1())
}

/// Wrap an update for relay to other peers.
#[must_use]
pub fn update_frame(update: Vec<u8>) -> Vec<u8> {
    Message::Sync(SyncMessage::Update(update)).encode_v1()
}
