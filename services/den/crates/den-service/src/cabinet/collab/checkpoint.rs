//! Deriving immutable versions from live collaborative state, and compaction.

use super::{
    require_user, store,
    version::{self, NewVersion, VersionOrigin},
};
use crate::cabinet::{db_error, pages};
use den_cabinet::{ActorScope, Authority, CabinetError, CabinetItemRef, CabinetVersionRef};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointOutcome {
    /// A new immutable version was derived and is now current.
    Created(CabinetVersionRef),
    /// Nothing changed since the current version; no empty revision is ever written.
    Unchanged,
}

/// Explicit save by a person with write authority.
///
/// # Errors
/// `NotFound` for unreadable pages, `NotAuthorized` without write authority.
pub async fn checkpoint(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
) -> Result<CheckpointOutcome, CabinetError> {
    require_user(scope)?;
    let page = pages::authorize(pool, scope, reference, Authority::Write).await?;
    run(pool, page.id, reference).await
}

/// System-initiated checkpoint (quiescence timer). The caller has already authorized the
/// connection that produced the edits; authorship comes from the update log.
///
/// # Errors
/// `NotFound` when the page does not exist.
pub async fn checkpoint_idle(
    pool: &PgPool,
    reference: &CabinetItemRef,
) -> Result<CheckpointOutcome, CabinetError> {
    let item_id = sqlx::query_scalar!(
        "SELECT id FROM cabinet_items WHERE cabinet_ref = $1",
        reference.as_str()
    )
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .ok_or(CabinetError::NotFound)?;
    run(pool, item_id, reference).await
}

async fn run(
    pool: &PgPool,
    item_id: Uuid,
    reference: &CabinetItemRef,
) -> Result<CheckpointOutcome, CabinetError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    pages::lock(&mut tx).await?;
    store::lock_item(&mut tx, item_id).await?;
    let outcome = checkpoint_in_tx(&mut tx, item_id, reference).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(outcome)
}

/// The caller holds the global fence and the item lock.
pub(super) async fn checkpoint_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    item_id: Uuid,
    reference: &CabinetItemRef,
) -> Result<CheckpointOutcome, CabinetError> {
    let Some(loaded) = store::load(tx, item_id).await? else {
        return Ok(CheckpointOutcome::Unchanged);
    };
    let current = sqlx::query!(
        r#"SELECT v.content AS "content!", v.collab_log_position
           FROM cabinet_items i
           JOIN cabinet_item_versions v ON v.id = i.current_version_id
           WHERE i.id = $1"#,
        item_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(CabinetError::NotFound)?;
    // A freshly seeded document has no log rows, so opening a page never rewrites its history.
    if loaded.position <= current.collab_log_position.unwrap_or(0) {
        return Ok(CheckpointOutcome::Unchanged);
    }
    let rendered = loaded.doc.render();
    if rendered.markdown == current.content {
        return Ok(CheckpointOutcome::Unchanged);
    }
    let author = loaded
        .last_author
        .ok_or_else(|| CabinetError::Policy("collaborative update has no author".into()))?;
    let created = version::append(
        tx,
        NewVersion {
            item_id,
            reference,
            markdown: rendered.markdown,
            author: &author,
            origin: VersionOrigin::CollabCheckpoint,
            position: loaded.position,
            title: None,
        },
    )
    .await?;
    Ok(CheckpointOutcome::Created(created))
}

/// Fold the log into a fresh snapshot. With `erase`, the document epoch is bumped so clients that
/// still hold older state discard it instead of resurrecting removed text.
///
/// Compaction drops deleted text from the stored document. It does **not** rewrite earlier
/// version rows, which keep their Markdown for citation integrity; hard purge of those is a
/// separate operator action.
///
/// # Errors
/// `NotFound` when the page has no collaborative document.
pub async fn compact(
    pool: &PgPool,
    reference: &CabinetItemRef,
    erase: bool,
) -> Result<i32, CabinetError> {
    let item_id = sqlx::query_scalar!(
        "SELECT id FROM cabinet_items WHERE cabinet_ref = $1",
        reference.as_str()
    )
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .ok_or(CabinetError::NotFound)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    pages::lock(&mut tx).await?;
    store::lock_item(&mut tx, item_id).await?;
    // Make sure no un-versioned edits are folded away before the log disappears.
    checkpoint_in_tx(&mut tx, item_id, reference).await?;
    let loaded = store::load(&mut tx, item_id)
        .await?
        .ok_or(CabinetError::NotFound)?;
    let epoch = store::replace_snapshot(
        &mut tx,
        item_id,
        &loaded.doc.snapshot(),
        loaded.position,
        erase,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(epoch)
}
