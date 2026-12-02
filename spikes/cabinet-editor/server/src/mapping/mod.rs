//! Markdown <-> Yjs mapping for the y-prosemirror / Milkdown node layout.
//!
//! The client (Milkdown + y-prosemirror) owns the XmlFragment named [`FRAGMENT`]. The server must
//! read it to produce checkpoints and write it to apply non-CRDT (Bear) writes.
pub mod from_md;
pub mod to_md;

pub const FRAGMENT: &str = "prosemirror";
