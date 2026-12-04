//! Connection-local registry writes for fenced local output persistence.
use super::{
    artifact_from_row, link_from_row, new_artifact_ref, validate_json_object, validate_non_empty,
    validate_sha256, ArtifactLink, ArtifactLinkRow, ArtifactMetadata, ArtifactRow,
    AttachArtifactInput, DenError, FinalizeArtifactInput, ReserveArtifactInput, Uuid,
};
use sqlx::PgConnection;

pub async fn reserve_artifact_on(
    connection: &mut PgConnection,
    input: ReserveArtifactInput,
) -> Result<ArtifactMetadata, DenError> {
    validate_non_empty("artifact kind", &input.kind)?;
    validate_json_object("provenance", &input.provenance)?;
    validate_json_object("metadata", &input.metadata)?;

    let artifact_ref = new_artifact_ref();
    let row = sqlx::query_as!(
        ArtifactRow,
        "INSERT INTO artifacts (
            artifact_ref, bear_id, created_by_user_id, owner_profile, kind,
            title, summary, content_type, storage_kind, visibility, provenance,
            metadata, expires_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
         RETURNING
            id, artifact_ref, bear_id, created_by_user_id, owner_profile, kind,
            title, summary, content_type, storage_kind, storage_key, content_bytes,
            content_sha256, lifecycle, visibility, provenance, metadata, expires_at,
            finalized_at, deleted_at, created_at, updated_at",
        artifact_ref,
        input.bear_id,
        input.created_by_user_id,
        input.owner_profile.as_str(),
        input.kind,
        input.title,
        input.summary,
        input.content_type,
        input.storage_kind.as_str(),
        input.visibility.as_str(),
        input.provenance,
        input.metadata,
        input.expires_at,
    )
    .fetch_one(&mut *connection)
    .await?;

    artifact_from_row(row)
}

pub async fn attach_artifact_on(
    connection: &mut PgConnection,
    input: AttachArtifactInput,
) -> Result<ArtifactLink, DenError> {
    validate_non_empty("target kind", &input.target_kind)?;
    validate_non_empty("target id", &input.target_id)?;
    validate_non_empty("artifact link role", &input.role)?;
    validate_json_object("metadata", &input.metadata)?;

    let row = sqlx::query_as!(
        ArtifactLinkRow,
        "WITH artifact AS (
            SELECT id, artifact_ref FROM artifacts
            WHERE bear_id = $1 AND artifact_ref = $2 AND lifecycle <> 'deleted'
         )
         INSERT INTO artifact_links (
            artifact_id, target_kind, target_id, role, metadata, created_by_user_id
         )
         SELECT id, $3, $4, $5, $6, $7 FROM artifact
         ON CONFLICT (artifact_id, target_kind, target_id, role)
         DO UPDATE SET metadata = EXCLUDED.metadata
         RETURNING id,
            (SELECT artifact_ref FROM artifact) AS \"artifact_ref!\",
            target_kind, target_id, role, metadata, created_by_user_id, created_at",
        input.bear_id,
        &input.artifact_ref,
        input.target_kind,
        input.target_id,
        input.role,
        input.metadata,
        input.created_by_user_id,
    )
    .fetch_optional(&mut *connection)
    .await?;

    match row {
        Some(row) => link_from_row(row),
        None => Err(DenError::NotFound(format!(
            "artifact not found or deleted: {}",
            input.artifact_ref
        ))),
    }
}

pub async fn finalize_metadata_only_artifact_on(
    connection: &mut PgConnection,
    input: FinalizeArtifactInput,
) -> Result<ArtifactMetadata, DenError> {
    validate_json_object("metadata", &input.metadata)?;
    if let Some(storage_key) = &input.storage_key {
        validate_non_empty("storage key", storage_key)?;
    }
    if let Some(bytes) = input.content_bytes {
        if bytes < 0 {
            return Err(DenError::ValidationError(
                "content_bytes must be non-negative".to_string(),
            ));
        }
    }
    if let Some(hash) = &input.content_sha256 {
        validate_sha256(hash)?;
    }

    let row = sqlx::query_as!(
        ArtifactRow,
        "UPDATE artifacts
         SET lifecycle = 'finalized', storage_key = $3, content_bytes = $4,
             content_sha256 = $5, metadata = $6, finalized_at = NOW(), updated_at = NOW()
         WHERE artifact_ref = $1
           AND bear_id = $2
           AND lifecycle = 'pending'
           AND storage_kind = 'db_text'
         RETURNING
            id, artifact_ref, bear_id, created_by_user_id, owner_profile, kind,
            title, summary, content_type, storage_kind, storage_key, content_bytes,
            content_sha256, lifecycle, visibility, provenance, metadata, expires_at,
            finalized_at, deleted_at, created_at, updated_at",
        input.artifact_ref,
        input.bear_id,
        input.storage_key,
        input.content_bytes,
        input.content_sha256,
        input.metadata,
    )
    .fetch_optional(&mut *connection)
    .await?;

    match row {
        Some(row) => artifact_from_row(row),
        None => Err(DenError::ValidationError(format!(
            "artifact {} is not pending or does not exist",
            input.artifact_ref
        ))),
    }
}

/// Raw connection-local lookup. Protected metadata requires an owner-bound output
/// authority; unrestricted callers must use `get_artifact_metadata` instead.
pub async fn get_artifact_metadata_on(
    connection: &mut PgConnection,
    bear_id: Uuid,
    artifact_ref: &str,
) -> Result<ArtifactMetadata, DenError> {
    let row = sqlx::query_as!(
        ArtifactRow,
        "SELECT
            id, artifact_ref, bear_id, created_by_user_id, owner_profile, kind,
            title, summary, content_type, storage_kind, storage_key, content_bytes,
            content_sha256, lifecycle, visibility, provenance, metadata, expires_at,
            finalized_at, deleted_at, created_at, updated_at
         FROM artifacts
         WHERE bear_id = $1 AND artifact_ref = $2",
        bear_id,
        artifact_ref,
    )
    .fetch_optional(&mut *connection)
    .await?;

    match row {
        Some(row) => artifact_from_row(row),
        None => Err(DenError::NotFound(format!(
            "artifact not found: {artifact_ref}"
        ))),
    }
}
