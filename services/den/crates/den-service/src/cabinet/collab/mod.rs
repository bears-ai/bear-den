//! Collaborative page bodies over Postgres (ADR-0057, Cabinet plan Phase 7).
//!
//! A page that has a row in `cabinet_collab_documents` has exactly one writable live body: its
//! Yjs update log. Versions of such a page are derived by Den from that state (checkpoints and
//! routed writes) and record the log position they cover, so `current_version` can never drift
//! from the document. Pages without a document keep the original single-writer behavior.
//!
//! This module owns storage and authorization. It holds no sockets and no live peers; the web
//! layer keeps rooms and relays updates, but Postgres is always canonical, so a restart loses
//! nothing.

mod checkpoint;
mod store;
mod version;
mod write;

#[cfg(test)]
mod tests;

pub use checkpoint::{checkpoint, checkpoint_idle, compact, CheckpointOutcome};
pub use version::VersionOrigin;
pub(super) use write::{apply_markdown, publish_approved, sync_before_write};

use super::{db_error, pages};
use den_cabinet::{Actor, ActorScope, Authority, CabinetError, CabinetItemRef, Lifecycle};
use den_cabinet_collab::CollabDoc;
use sqlx::PgPool;

/// Layout of the editor/mapper node and attribute names. Bump together with the client.
pub const SCHEMA_VERSION: i16 = 1;

/// Upper bound for one client update; matches the table's CHECK constraint.
pub const MAX_UPDATE_BYTES: usize = 1 << 20;

/// Collaboration is for people. Bears write through [`apply_markdown`] with their own scope.
fn require_user(scope: &ActorScope) -> Result<(), CabinetError> {
    match scope.actor {
        Actor::User { .. } => Ok(()),
        Actor::Bear { .. } => Err(CabinetError::NotAuthorized),
    }
}

/// Everything a connecting editor needs to start from the server's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDocument {
    pub epoch: i32,
    pub schema_version: i16,
    /// False when the viewer may read but not edit, or the page is archived.
    pub can_write: bool,
    pub snapshot: Vec<u8>,
    /// Log rows after the snapshot, oldest first.
    pub updates: Vec<Vec<u8>>,
    /// Highest log position included in `updates` (or the snapshot's, when there are none).
    pub position: i64,
}

/// Load a page's collaborative document for an authorized reader, creating it from the current
/// version on first use.
///
/// Creation is deterministic and happens once under a lock: two independent seedings of the same
/// Markdown would not merge (each gets its own Yjs identities and the content would duplicate).
///
/// # Errors
/// `NotAuthorized` for Bears and `NotFound` for unreadable or deleted pages (silent denial).
pub async fn open(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
) -> Result<OpenDocument, CabinetError> {
    require_user(scope)?;
    let page = pages::authorize(pool, scope, reference, Authority::Read).await?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    pages::lock(&mut tx).await?;
    store::lock_item(&mut tx, page.id).await?;
    let item = store::item(&mut tx, page.id).await?;
    if item.lifecycle == Lifecycle::Deleted {
        return Err(CabinetError::NotFound);
    }
    if store::document(&mut tx, page.id).await?.is_none() {
        let seed = CollabDoc::new();
        let _ = seed.replace_markdown(&item.current_content);
        store::create_document(&mut tx, page.id, &seed.snapshot()).await?;
    }
    let document = store::document(&mut tx, page.id)
        .await?
        .ok_or_else(|| CabinetError::Storage("collaborative document vanished".into()))?;
    let rows = store::updates_after(&mut tx, page.id, document.snapshot_through).await?;
    tx.commit().await.map_err(db_error)?;
    let position = rows.last().map_or(document.snapshot_through, |row| row.id);
    Ok(OpenDocument {
        epoch: document.epoch,
        schema_version: document.schema_version,
        can_write: page.can_write && item.lifecycle == Lifecycle::Active,
        snapshot: document.snapshot,
        updates: rows.into_iter().map(|row| row.update_v1).collect(),
        position,
    })
}

/// What an open connection must keep re-checking: its authority and the document generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub epoch: i32,
    pub can_write: bool,
}

/// Cheap, lock-free re-authorization for long-lived connections. Never creates a document.
///
/// # Errors
/// `NotFound` once the page is unreadable, deleted or has no document; `NotAuthorized` for Bears.
pub async fn access(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
) -> Result<Access, CabinetError> {
    require_user(scope)?;
    let page = pages::authorize(pool, scope, reference, Authority::Read).await?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let item = store::item(&mut tx, page.id).await?;
    let document = store::document(&mut tx, page.id)
        .await?
        .ok_or(CabinetError::NotFound)?;
    if item.lifecycle == Lifecycle::Deleted {
        return Err(CabinetError::NotFound);
    }
    Ok(Access {
        epoch: document.epoch,
        can_write: page.can_write && item.lifecycle == Lifecycle::Active,
    })
}

/// Append a client update the caller has already applied to its live document. Returns the log
/// position. Authorization is checked here on every call, never cached.
///
/// # Errors
/// `NotFound` for unreadable pages, `NotAuthorized` without write authority, `Policy` for an
/// archived page, an oversized or undecodable update, or an epoch the document has moved past.
pub async fn append_update(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
    expected_epoch: i32,
    update: &[u8],
) -> Result<i64, CabinetError> {
    require_user(scope)?;
    if update.is_empty() || update.len() > MAX_UPDATE_BYTES {
        return Err(CabinetError::Policy("collaborative update size".into()));
    }
    CollabDoc::validate_update(update)
        .map_err(|_| CabinetError::Policy("malformed collaborative update".into()))?;
    let page = pages::authorize(pool, scope, reference, Authority::Write).await?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    // Per-item only: appends never wait on the global Cabinet fence, and checkpoints (which hold
    // the fence) take this lock second, so the two cannot deadlock.
    store::lock_item(&mut tx, page.id).await?;
    if store::item(&mut tx, page.id).await?.lifecycle != Lifecycle::Active {
        return Err(CabinetError::Policy("page is not editable".into()));
    }
    let document = store::document(&mut tx, page.id)
        .await?
        .ok_or(CabinetError::NotFound)?;
    if document.epoch != expected_epoch {
        return Err(CabinetError::Policy(
            "collaborative document was reset; reload".into(),
        ));
    }
    let position = store::insert_update(&mut tx, page.id, scope, update).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(position)
}
