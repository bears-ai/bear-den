use thiserror::Error;

/// Failures decoding or applying client-supplied Yjs bytes. Never carries document content.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CollabError {
    #[error("malformed Yjs update: {0}")]
    MalformedUpdate(String),
    #[error("malformed state vector: {0}")]
    MalformedStateVector(String),
    #[error("malformed sync frame: {0}")]
    MalformedFrame(String),
}
