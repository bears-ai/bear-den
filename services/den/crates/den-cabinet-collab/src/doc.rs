use crate::{
    error::CollabError,
    mapping::{from_md, to_md, FRAGMENT},
};
use std::sync::{Arc, Mutex};
use yrs::{
    updates::{decoder::Decode, encoder::Encode},
    Doc, OffsetKind, Options, ReadTxn, StateVector, Transact, Update, XmlFragment,
};

/// One page body as a Yjs document. Cheap to construct; owns no I/O.
pub struct CollabDoc {
    doc: Doc,
}

/// The outcome of applying Markdown to a live document.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Replacement {
    /// Incremental Yjs update to persist and broadcast; `None` when the body was already equal.
    pub update: Option<Vec<u8>>,
    /// Markdown constructs the mapper could only preserve as literal text.
    pub warnings: Vec<String>,
}

/// Key under which `replace_markdown` temporarily observes its own transaction.
const OBSERVER_KEY: &str = "cabinet-collab-replace-markdown";

/// Offsets must be UTF-16 so they agree with JavaScript Yjs clients.
fn new_doc() -> Doc {
    Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    })
}

impl Default for CollabDoc {
    fn default() -> Self {
        Self::new()
    }
}

impl CollabDoc {
    #[must_use]
    pub fn new() -> Self {
        Self { doc: new_doc() }
    }

    /// Rebuild a document from a compacted snapshot followed by the update log, in order.
    ///
    /// # Errors
    /// Fails if any stored update is not a valid Yjs v1 update.
    pub fn restore<'a>(updates: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, CollabError> {
        let doc = Self::new();
        for update in updates {
            doc.apply_update(update)?;
        }
        Ok(doc)
    }

    /// Reject bytes that are not a decodable v1 update, without needing a document. Decoding
    /// cannot prove an update is *applicable*; [`Self::apply_update`] does that.
    ///
    /// # Errors
    /// Fails if `bytes` is not a valid Yjs v1 update.
    pub fn validate_update(bytes: &[u8]) -> Result<(), CollabError> {
        Update::decode_v1(bytes)
            .map(|_| ())
            .map_err(|error| CollabError::MalformedUpdate(error.to_string()))
    }

    /// Whether an update carries no changes (a sync step 2 answering a peer that is up to date).
    ///
    /// # Errors
    /// Fails if `bytes` is not a valid Yjs v1 update.
    pub fn is_empty_update(bytes: &[u8]) -> Result<bool, CollabError> {
        Update::decode_v1(bytes)
            .map(|update| update.is_empty())
            .map_err(|error| CollabError::MalformedUpdate(error.to_string()))
    }

    /// Apply a v1 update from a client or from storage. Idempotent and order-independent.
    ///
    /// # Errors
    /// Fails if `bytes` is not a valid Yjs v1 update.
    pub fn apply_update(&self, bytes: &[u8]) -> Result<(), CollabError> {
        let update = Update::decode_v1(bytes)
            .map_err(|error| CollabError::MalformedUpdate(error.to_string()))?;
        self.doc
            .transact_mut()
            .apply_update(update)
            .map_err(|error| CollabError::MalformedUpdate(error.to_string()))
    }

    /// Encoded state vector (sync step 1 payload).
    #[must_use]
    pub fn state_vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    /// Everything the holder of `remote_state_vector` is missing (sync step 2 payload).
    ///
    /// # Errors
    /// Fails if the state vector is malformed.
    pub fn diff_since(&self, remote_state_vector: &[u8]) -> Result<Vec<u8>, CollabError> {
        let remote = StateVector::decode_v1(remote_state_vector)
            .map_err(|error| CollabError::MalformedStateVector(error.to_string()))?;
        Ok(self.doc.transact().encode_state_as_update_v1(&remote))
    }

    /// The whole document as a single update: the compaction base for the stored log.
    #[must_use]
    pub fn snapshot(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    /// Canonical Markdown for the current state, with constructs it could not map listed.
    #[must_use]
    pub fn render(&self) -> to_md::Rendered {
        let fragment = self.doc.get_or_insert_xml_fragment(FRAGMENT);
        to_md::render(&self.doc.transact(), &fragment)
    }

    /// Make the body equal `markdown` as a minimal block-level Yjs transaction.
    ///
    /// Blocks that already match at the start and end are untouched, so concurrent live edits
    /// there survive. A concurrent edit inside the replaced range is overwritten (block
    /// granularity, not character granularity).
    #[must_use]
    pub fn replace_markdown(&self, markdown: &str) -> Replacement {
        let parsed = from_md::parse(markdown);
        let scratch = new_doc();
        let scratch_fragment = scratch.get_or_insert_xml_fragment(FRAGMENT);
        {
            let mut txn = scratch.transact_mut();
            for (index, block) in parsed.blocks.iter().enumerate() {
                from_md::insert_block(&mut txn, &scratch_fragment, to_index(index), block);
            }
        }
        let new_blocks = to_md::render_blocks(&scratch.transact(), &scratch_fragment).0;

        let fragment = self.doc.get_or_insert_xml_fragment(FRAGMENT);
        let old_blocks = to_md::render_blocks(&self.doc.transact(), &fragment).0;

        let shortest = old_blocks.len().min(new_blocks.len());
        let prefix = (0..shortest)
            .take_while(|&i| old_blocks[i] == new_blocks[i])
            .count();
        let suffix = (0..shortest - prefix)
            .take_while(|&i| {
                old_blocks[old_blocks.len() - 1 - i] == new_blocks[new_blocks.len() - 1 - i]
            })
            .count();

        // Capture the transaction's own update: deletions do not advance the state vector, so
        // comparing vectors would miss a pure removal.
        let captured: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let sink = Arc::clone(&captured);
        self.doc
            .observe_update_v1(OBSERVER_KEY, move |_, event| {
                *sink.lock().expect("update sink") = Some(event.update.clone());
            })
            .expect("observe_update_v1 on an owned doc");
        {
            let mut txn = self.doc.transact_mut();
            for _ in prefix..old_blocks.len() - suffix {
                fragment.remove(&mut txn, to_index(prefix));
            }
            for (offset, block) in parsed.blocks[prefix..new_blocks.len() - suffix]
                .iter()
                .enumerate()
            {
                from_md::insert_block(&mut txn, &fragment, to_index(prefix + offset), block);
            }
        }
        self.doc
            .unobserve_update_v1(OBSERVER_KEY)
            .expect("unobserve");
        let update = captured.lock().expect("update sink").take();
        Replacement {
            update,
            warnings: parsed.warnings,
        }
    }
}

/// Block counts are bounded by page size limits far below `u32::MAX`.
fn to_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}
