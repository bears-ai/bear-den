//! Routing non-CRDT writes (Bear, MCP, form, approved proposals) through the live document.
//!
//! Callers are `update_item` and `pages::review`; both already hold the global Cabinet fence and
//! the item row lock.

use super::{
    checkpoint::checkpoint_in_tx,
    store,
    version::{self, NewVersion, VersionOrigin},
};
use den_cabinet::{ActorScope, CabinetError, CabinetItemRef};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Bring `current_version` up to date with live edits before a caller compares `base_version`.
/// Returns whether the page has a collaborative document (and is therefore routed through it).
pub(in crate::cabinet) async fn sync_before_write(
    tx: &mut Transaction<'_, Postgres>,
    item_id: Uuid,
    reference: &CabinetItemRef,
) -> Result<bool, CabinetError> {
    store::lock_item(tx, item_id).await?;
    if store::document(tx, item_id).await?.is_none() {
        return Ok(false);
    }
    checkpoint_in_tx(tx, item_id, reference).await?;
    Ok(true)
}

/// The document's canonical Markdown after a write, and the log position it corresponds to.
pub(in crate::cabinet) struct Applied {
    pub markdown: String,
    pub position: i64,
}

/// Make the live body equal `markdown` as a block-level diff authored by `scope`, so the change
/// reaches open editors and never discards edits in untouched blocks.
pub(in crate::cabinet) async fn apply_markdown(
    tx: &mut Transaction<'_, Postgres>,
    item_id: Uuid,
    markdown: &str,
    scope: &ActorScope,
) -> Result<Applied, CabinetError> {
    let loaded = store::load(tx, item_id)
        .await?
        .ok_or_else(|| CabinetError::Storage("collaborative document vanished".into()))?;
    let replacement = loaded.doc.replace_markdown(markdown);
    let position = match replacement.update {
        Some(update) => store::insert_update(tx, item_id, scope, &update).await?,
        None => loaded.position,
    };
    Ok(Applied {
        markdown: loaded.doc.render().markdown,
        position,
    })
}

/// Publish an approved proposal on a collaborative page: apply it to the document and make the
/// resulting derived version current, so `current_version` is never a raw proposal body that the
/// document does not match. The proposal row keeps its approved review state as the audit record.
pub(in crate::cabinet) async fn publish_approved(
    tx: &mut Transaction<'_, Postgres>,
    item_id: Uuid,
    reference: &CabinetItemRef,
    content: &str,
    author: &ActorScope,
    title: Option<&str>,
) -> Result<(), CabinetError> {
    let applied = apply_markdown(tx, item_id, content, author).await?;
    version::append(
        tx,
        NewVersion {
            item_id,
            reference,
            markdown: applied.markdown,
            author,
            origin: VersionOrigin::CollabWrite,
            position: applied.position,
            title,
        },
    )
    .await?;
    Ok(())
}
