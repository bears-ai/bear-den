//! Collaborative Cabinet page bodies: the Yjs document, its Markdown mapping and
//! sync-protocol framing.
//!
//! This crate is deliberately free of storage, transport and authorization. The
//! caller (`den-service`/`den-web`) decides who may apply an update; this crate
//! only guarantees that applying updates is order-independent and that the same
//! document state always renders to the same canonical Markdown.
//!
//! See `docs/decisions/adr-0057-cabinet-collaborative-editing-yjs-milkdown.md`.

mod doc;
mod error;
pub mod mapping;
pub mod protocol;

pub use doc::{CollabDoc, Replacement};
pub use error::CollabError;
pub use mapping::to_md::Rendered;
