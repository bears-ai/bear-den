//! Typed control channel. Binary frames are y-protocol sync (`den_cabinet_collab::protocol`);
//! text frames are these JSON control messages, so control data never rides inside document bytes.

use axum::extract::ws::{CloseFrame, Message};
use den_service::cabinet::collab::{CheckpointOutcome, OpenDocument};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ServerControl {
    /// First frame. A client whose `schema_version` or stored epoch differs must discard its
    /// local replica before syncing.
    Hello {
        epoch: i32,
        schema_version: i16,
        can_write: bool,
    },
    /// Answer to an explicit save; `version_ref` is absent when nothing had changed.
    Saved { version_ref: Option<String> },
}

impl ServerControl {
    pub(super) fn hello(opened: &OpenDocument) -> Self {
        Self::Hello {
            epoch: opened.epoch,
            schema_version: opened.schema_version,
            can_write: opened.can_write,
        }
    }

    pub(super) fn saved(outcome: CheckpointOutcome) -> Self {
        Self::Saved {
            version_ref: match outcome {
                CheckpointOutcome::Created(version) => Some(version.as_str().to_owned()),
                CheckpointOutcome::Unchanged => None,
            },
        }
    }

    pub(super) fn message(&self) -> Message {
        // ponytail: serializing a closed enum of plain fields cannot fail.
        Message::text(serde_json::to_string(self).expect("control message serializes"))
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ClientControl {
    /// Explicit save: fold live edits into a version now.
    Save,
}

/// Why the server ended a connection. The client reconnects (and re-syncs) on all but `Denied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CloseReason {
    /// Authority lost, page gone, or a write was refused.
    Denied,
    /// The document was compacted or its authority changed; reconnect for a fresh `Hello`.
    Reset,
    /// Too many writes, or the connection fell behind the room.
    Overloaded,
    Malformed,
}

impl CloseReason {
    pub(super) fn frame(self) -> Message {
        let (code, reason) = match self {
            Self::Denied => (4401, "denied"),
            Self::Reset => (4409, "reset"),
            Self::Overloaded => (1013, "overloaded"),
            Self::Malformed => (1007, "malformed"),
        };
        Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))
    }
}
