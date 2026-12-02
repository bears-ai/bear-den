use crate::cabinet::{actor_denormalized, db_error, scope_json, violation};
use den_cabinet::{
    ActorScope, CabinetError, CabinetItemRef, CabinetVersionRef, ItemVersion, ReviewState,
};
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

/// Where a version's content came from. Stored in `cabinet_item_versions.origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionOrigin {
    /// Written directly by the original single-writer path.
    Write,
    /// Derived by Den from live collaborative edits.
    CollabCheckpoint,
    /// A non-CRDT write (Bear, MCP, form) applied through the collaborative document.
    CollabWrite,
}

impl VersionOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::CollabCheckpoint => "collab_checkpoint",
            Self::CollabWrite => "collab_write",
        }
    }
}

pub(super) struct NewVersion<'a> {
    pub item_id: Uuid,
    pub reference: &'a CabinetItemRef,
    pub markdown: String,
    pub author: &'a ActorScope,
    pub origin: VersionOrigin,
    /// Update-log position the content corresponds to.
    pub position: i64,
    pub title: Option<&'a str>,
}

/// Append a published version derived from the live document and make it current. The caller
/// holds the global Cabinet fence and the item lock.
pub(super) async fn append(
    tx: &mut Transaction<'_, Postgres>,
    new: NewVersion<'_>,
) -> Result<CabinetVersionRef, CabinetError> {
    let current = sqlx::query!(
        r#"SELECT v.version_ref AS "current_ref!",
                  (SELECT COALESCE(max(revision), 0) FROM cabinet_item_versions
                    WHERE item_id = $1) AS "max_revision!"
           FROM cabinet_items i
           JOIN cabinet_item_versions v ON v.id = i.current_version_id
           WHERE i.id = $1"#,
        new.item_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(CabinetError::NotFound)?;
    let base = CabinetVersionRef::parse(&current.current_ref).map_err(violation)?;
    let revision = u32::try_from(current.max_revision)
        .ok()
        .and_then(|max| max.checked_add(1))
        .ok_or_else(|| CabinetError::Policy("revision overflow".into()))?;
    let now = OffsetDateTime::now_utc();
    let version = ItemVersion::with_review_state(
        CabinetVersionRef::mint(),
        new.reference.clone(),
        revision,
        new.markdown,
        new.author.clone(),
        now,
        Some(base.clone()),
        ReviewState::None,
    )
    .map_err(violation)?;
    let (user_id, bear_id) = actor_denormalized(new.author);
    let revision_db =
        i32::try_from(revision).map_err(|_| CabinetError::Policy("revision overflow".into()))?;
    let version_id = sqlx::query_scalar!(
        r#"INSERT INTO cabinet_item_versions
            (version_ref, item_id, revision, content, content_sha256, base_version_ref, review,
             authored_by, authored_by_user_id, authored_by_bear_id, authored_at,
             origin, collab_log_position)
           VALUES ($1, $2, $3, $4, $5, $6, 'none', $7, $8, $9, $10, $11, $12)
           RETURNING id"#,
        version.version_ref().as_str(),
        new.item_id,
        revision_db,
        version.content(),
        version.content_sha256(),
        base.as_str(),
        scope_json(new.author)?,
        user_id,
        bear_id,
        now,
        new.origin.as_str(),
        new.position
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "UPDATE cabinet_items
         SET current_version_id = $2, title = COALESCE($3, title), updated_at = $4
         WHERE id = $1",
        new.item_id,
        version_id,
        new.title,
        now
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(version.version_ref().clone())
}
