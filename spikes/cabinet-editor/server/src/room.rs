//! A page room: one Yjs document, its append-only update log, and checkpointed versions.
//!
//! ponytail: everything is in memory. Production would persist the update log and versions in
//! Postgres via SQLx; the log here exists so the retention check can inspect real update bytes.
use crate::mapping::{from_md, to_md, FRAGMENT};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use tokio::sync::mpsc::UnboundedSender;
use yrs::{
    sync::{Message, SyncMessage},
    updates::{decoder::Decode, encoder::Encode},
    Doc, OffsetKind, Options, Transact, TransactionMut, Update, XmlFragment,
};

pub enum Outgoing {
    Bin(Vec<u8>),
    Close,
}

pub struct Peer {
    pub tx: UnboundedSender<Outgoing>,
    pub token: String,
}

#[derive(Default)]
pub struct Shared {
    pub log: Mutex<Vec<Vec<u8>>>,
    pub peers: Mutex<HashMap<u64, Peer>>,
    pub dirty: AtomicBool,
    pub last_update: Mutex<Option<Instant>>,
    pub rejected: Mutex<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Version {
    pub version_ref: String,
    pub revision: u32,
    pub markdown: String,
    pub content_sha256: String,
    pub unsupported: Vec<String>,
}

#[derive(Debug)]
pub enum BearWriteError {
    /// Stale `base_version`; carries the current one (the contract's `Conflict`).
    Conflict { current: String },
}

pub struct Room {
    pub doc: Doc,
    pub shared: Arc<Shared>,
    versions: Mutex<Vec<Version>>,
}

/// Offsets must be UTF-16 to match JavaScript Yjs clients.
pub fn new_doc() -> Doc {
    Doc::with_options(Options { offset_kind: OffsetKind::Utf16, ..Options::default() })
}

fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

impl Default for Room {
    fn default() -> Self {
        Self::new()
    }
}

impl Room {
    pub fn new() -> Self {
        let doc = new_doc();
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        doc
            .observe_update_v1("log", move |_: &TransactionMut, e| {
                s.log.lock().expect("log").push(e.update.clone());
                s.dirty.store(true, Ordering::SeqCst);
                *s.last_update.lock().expect("last") = Some(Instant::now());
                let msg = Message::Sync(SyncMessage::Update(e.update.clone())).encode_v1();
                for p in s.peers.lock().expect("peers").values() {
                    let _ = p.tx.send(Outgoing::Bin(msg.clone()));
                }
            })
            .expect("observe");
        Room { doc, shared, versions: Mutex::new(vec![]) }
    }

    pub fn apply_client_update(&self, bytes: &[u8]) -> Result<(), String> {
        let u = Update::decode_v1(bytes).map_err(|e| e.to_string())?;
        self.doc.transact_mut().apply_update(u).map_err(|e| e.to_string())
    }

    pub fn current(&self) -> Option<Version> {
        self.versions.lock().expect("versions").last().cloned()
    }

    pub fn versions(&self) -> Vec<Version> {
        self.versions.lock().expect("versions").clone()
    }

    pub fn log_bytes(&self) -> Vec<u8> {
        self.shared.log.lock().expect("log").concat()
    }

    pub fn is_dirty(&self) -> bool {
        self.shared.dirty.load(Ordering::SeqCst)
    }

    /// Derive an immutable version from the live Yjs state. Returns the new version, or `None`
    /// if the Markdown is unchanged (no empty revisions).
    pub fn checkpoint(&self) -> Option<Version> {
        let frag = self.doc.get_or_insert_xml_fragment(FRAGMENT);
        let rendered = to_md::render(&self.doc.transact(), &frag);
        self.shared.dirty.store(false, Ordering::SeqCst);
        let mut versions = self.versions.lock().expect("versions");
        if versions.last().is_some_and(|v| v.markdown == rendered.markdown) {
            return None;
        }
        let revision = versions.len() as u32 + 1;
        let v = Version {
            version_ref: format!("cabinet_version_{revision:032x}"),
            revision,
            content_sha256: sha(&rendered.markdown),
            markdown: rendered.markdown,
            unsupported: rendered.unsupported.into_iter().collect(),
        };
        versions.push(v.clone());
        Some(v)
    }

    /// Seed an empty page from Markdown (also the first step of any non-CRDT write).
    pub fn replace_blocks(&self, md: &str) -> Vec<String> {
        let parsed = from_md::parse(md);
        let tmp = new_doc();
        let tf = tmp.get_or_insert_xml_fragment(FRAGMENT);
        {
            let mut t = tmp.transact_mut();
            for (i, b) in parsed.blocks.iter().enumerate() {
                from_md::insert_block(&mut t, &tf, i as u32, b);
            }
        }
        let new_strs = to_md::render_blocks(&tmp.transact(), &tf).0;
        let frag = self.doc.get_or_insert_xml_fragment(FRAGMENT);
        let old_strs = to_md::render_blocks(&self.doc.transact(), &frag).0;
        // ponytail: block-level diff via common prefix/suffix. A concurrent human edit inside the
        // replaced middle range is overwritten; edits in untouched blocks survive. A finer diff
        // (per-block text diff) is the upgrade path.
        let max = old_strs.len().min(new_strs.len());
        let p = (0..max).take_while(|&i| old_strs[i] == new_strs[i]).count();
        let s = (0..max - p)
            .take_while(|&i| old_strs[old_strs.len() - 1 - i] == new_strs[new_strs.len() - 1 - i])
            .count();
        let mut txn = self.doc.transact_mut();
        for _ in p..old_strs.len() - s {
            frag.remove(&mut txn, p as u32);
        }
        for (j, b) in parsed.blocks[p..new_strs.len() - s].iter().enumerate() {
            from_md::insert_block(&mut txn, &frag, (p + j) as u32, b);
        }
        parsed.warnings
    }

    /// Non-CRDT write with the contract's stale-base semantics, applied as a Yjs transaction.
    pub fn bear_write(&self, base: Option<&str>, md: &str) -> Result<(Version, Vec<String>), BearWriteError> {
        if self.is_dirty() {
            self.checkpoint();
        }
        let current = self.current().map(|v| v.version_ref);
        if base != current.as_deref() {
            return Err(BearWriteError::Conflict { current: current.unwrap_or_default() });
        }
        let warnings = self.replace_blocks(md);
        let v = self.checkpoint().or_else(|| self.current()).expect("version");
        Ok((v, warnings))
    }
}
