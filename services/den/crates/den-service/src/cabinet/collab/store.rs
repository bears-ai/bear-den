//! SQL for the collaborative-document tables. Nothing here decides who may do what.

use crate::cabinet::{actor_denormalized, db_error, parse_lifecycle, scope_json};
use den_cabinet::{ActorScope, CabinetError, Lifecycle};
use den_cabinet_collab::CollabDoc;
use sqlx::{types::Json, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct ItemRow {
    pub lifecycle: Lifecycle,
    pub current_content: String,
}

pub(super) struct DocumentRow {
    pub epoch: i32,
    pub schema_version: i16,
    pub snapshot: Vec<u8>,
    pub snapshot_through: i64,
}

pub(super) struct UpdateRow {
    pub id: i64,
    pub update_v1: Vec<u8>,
    pub authored_by: ActorScope,
}

/// A document rebuilt from its snapshot and log, with the facts a checkpoint needs.
pub(super) struct Loaded {
    pub doc: CollabDoc,
    /// Highest log position folded into `doc`.
    pub position: i64,
    /// Author of the newest update after the snapshot, if any.
    pub last_author: Option<ActorScope>,
}

/// Serialize everything that touches one page's log. Always taken after the global Cabinet fence.
pub(super) async fn lock_item(tx: &mut Tx<'_>, item_id: Uuid) -> Result<(), CabinetError> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))::text AS \"locked!\"",
        item_id.to_string()
    )
    .fetch_one(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)
}

pub(super) async fn item(tx: &mut Tx<'_>, item_id: Uuid) -> Result<ItemRow, CabinetError> {
    let row = sqlx::query!(
        r#"SELECT i.lifecycle, v.content AS "content!"
           FROM cabinet_items i
           JOIN cabinet_item_versions v ON v.id = i.current_version_id
           WHERE i.id = $1"#,
        item_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(CabinetError::NotFound)?;
    Ok(ItemRow {
        lifecycle: parse_lifecycle(&row.lifecycle)?,
        current_content: row.content,
    })
}

pub(super) async fn document(
    tx: &mut Tx<'_>,
    item_id: Uuid,
) -> Result<Option<DocumentRow>, CabinetError> {
    sqlx::query_as!(
        DocumentRow,
        "SELECT epoch, schema_version, snapshot, snapshot_through
         FROM cabinet_collab_documents WHERE item_id = $1",
        item_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)
}

pub(super) async fn create_document(
    tx: &mut Tx<'_>,
    item_id: Uuid,
    snapshot: &[u8],
) -> Result<(), CabinetError> {
    sqlx::query!(
        "INSERT INTO cabinet_collab_documents (item_id, snapshot, schema_version)
         VALUES ($1, $2, $3) ON CONFLICT (item_id) DO NOTHING",
        item_id,
        snapshot,
        super::SCHEMA_VERSION
    )
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)
}

pub(super) async fn updates_after(
    tx: &mut Tx<'_>,
    item_id: Uuid,
    after: i64,
) -> Result<Vec<UpdateRow>, CabinetError> {
    let rows = sqlx::query!(
        r#"SELECT id, update_v1, authored_by AS "authored_by: Json<ActorScope>"
           FROM cabinet_collab_updates
           WHERE item_id = $1 AND id > $2
           ORDER BY id"#,
        item_id,
        after
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|row| UpdateRow {
            id: row.id,
            update_v1: row.update_v1,
            authored_by: row.authored_by.0,
        })
        .collect())
}

pub(super) async fn insert_update(
    tx: &mut Tx<'_>,
    item_id: Uuid,
    scope: &ActorScope,
    update: &[u8],
) -> Result<i64, CabinetError> {
    let (user_id, bear_id) = actor_denormalized(scope);
    sqlx::query_scalar!(
        "INSERT INTO cabinet_collab_updates
            (item_id, update_v1, authored_by, authored_by_user_id, authored_by_bear_id)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
        item_id,
        update,
        scope_json(scope)?,
        user_id,
        bear_id
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

/// Rebuild the live document from storage. `None` when the page has no collaborative document.
pub(super) async fn load(tx: &mut Tx<'_>, item_id: Uuid) -> Result<Option<Loaded>, CabinetError> {
    let Some(document) = document(tx, item_id).await? else {
        return Ok(None);
    };
    let rows = updates_after(tx, item_id, document.snapshot_through).await?;
    let doc = CollabDoc::restore(
        std::iter::once(document.snapshot.as_slice())
            .chain(rows.iter().map(|row| row.update_v1.as_slice())),
    )
    .map_err(|error| CabinetError::Storage(error.to_string()))?;
    Ok(Some(Loaded {
        doc,
        position: rows.last().map_or(document.snapshot_through, |row| row.id),
        last_author: rows.last().map(|row| row.authored_by.clone()),
    }))
}

/// Replace the snapshot with a freshly compacted one and drop the folded log rows.
pub(super) async fn replace_snapshot(
    tx: &mut Tx<'_>,
    item_id: Uuid,
    snapshot: &[u8],
    through: i64,
    bump_epoch: bool,
) -> Result<i32, CabinetError> {
    sqlx::query!(
        "DELETE FROM cabinet_collab_updates WHERE item_id = $1 AND id <= $2",
        item_id,
        through
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query_scalar!(
        "UPDATE cabinet_collab_documents
         SET snapshot = $2, snapshot_through = $3,
             epoch = epoch + CASE WHEN $4 THEN 1 ELSE 0 END,
             updated_at = clock_timestamp()
         WHERE item_id = $1 RETURNING epoch",
        item_id,
        snapshot,
        through,
        bump_epoch
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}
