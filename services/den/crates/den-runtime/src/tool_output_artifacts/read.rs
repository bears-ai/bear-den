//! Session-scoped legacy/durable reads with owner-qualified context validation.
use super::{
    artifact_denied, artifact_id_from_ref, artifacts, ArtifactStorageKind, ContextDependencies,
    ConversationOutputProtection, DenError, PgConnection, PgPool, ProtectedToolOutputOwner,
    ToolOutputArtifactRead, ToolOutputArtifactSelectRow, Uuid, Value,
};

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;

pub async fn read_tool_output_artifact(
    pool: &PgPool,
    bear_id: Uuid,
    session_id: &str,
    artifact_ref: &str,
    offset: usize,
    limit_chars: usize,
) -> Result<ToolOutputArtifactRead, DenError> {
    read_tool_output_artifact_with_output_protection(
        pool,
        bear_id,
        session_id,
        artifact_ref,
        offset,
        limit_chars,
        &ConversationOutputProtection::default(),
    )
    .await
}

/// The supplied snapshot must be the current caller's owner-bound context, not artifact metadata.
pub async fn read_tool_output_artifact_with_output_protection(
    pool: &PgPool,
    bear_id: Uuid,
    session_id: &str,
    artifact_ref: &str,
    offset: usize,
    limit_chars: usize,
    protection: &ConversationOutputProtection,
) -> Result<ToolOutputArtifactRead, DenError> {
    protection.authority_for_write()?;
    // Lookup finishes before the authority acquires its one PG connection.
    let (row, registry_metadata) = {
        let mut connection = pool.acquire().await?;
        load_tool_output_on(&mut connection, bear_id, session_id, artifact_ref).await?
    };
    let mut dependencies = ContextDependencies::from_metadata(&row.metadata)?;
    dependencies.union_from(&ContextDependencies::from_metadata(&registry_metadata)?);
    let protection = protection.clone().with_context_dependencies(&dependencies);
    if let Some(authority) = protection.authority_for_write()? {
        validate_artifact_owner(&row.metadata, bear_id, &authority)?;
        validate_artifact_owner(&registry_metadata, bear_id, &authority)?;
        let session_id = session_id.to_owned();
        let artifact_ref = artifact_ref.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let (mut row, mut registry_metadata) =
                        load_tool_output_on(connection, bear_id, &session_id, &artifact_ref)
                            .await?;
                    // A concurrent replacement cannot introduce dependencies after the fence was taken.
                    let authority = protection
                        .authority_for_write()?
                        .ok_or_else(artifact_denied)?;
                    validate_artifact_owner(&row.metadata, bear_id, &authority)?;
                    // Registry absence is represented by null, not by an invented owner.
                    if !registry_metadata.is_null()
                        && registry_metadata.get("legacy_tool_output_id").is_some()
                    {
                        validate_artifact_owner(&registry_metadata, bear_id, &authority)?;
                    }
                    protection.protect_metadata(&mut registry_metadata)?;
                    protection.protect_metadata(&mut row.metadata)?;
                    render_tool_output(row, offset, limit_chars)
                })
            })
            .await;
    }
    render_tool_output(row, offset, limit_chars)
}

fn validate_artifact_owner(
    metadata: &Value,
    bear_id: Uuid,
    authority: &den_service::personal_memory::PersonalOutputAuthority,
) -> Result<(), DenError> {
    if ContextDependencies::from_metadata(metadata)?.is_empty() {
        return Ok(());
    }
    let owner: ProtectedToolOutputOwner = serde_json::from_value(
        metadata
            .get("den_tool_output_owner")
            .cloned()
            .ok_or_else(artifact_denied)?,
    )
    .map_err(|_| artifact_denied())?;
    if owner.bear_id != bear_id {
        return Err(artifact_denied());
    }
    authority.require_destination(
        owner.bear_id,
        Some(owner.user_id),
        Some(owner.conversation_id),
    )
}

async fn load_tool_output_on(
    connection: &mut PgConnection,
    bear_id: Uuid,
    session_id: &str,
    artifact_ref: &str,
) -> Result<(ToolOutputArtifactSelectRow, Value), DenError> {
    let (id, registry_metadata) = match artifact_id_from_ref(artifact_ref) {
        Ok(id) => (id, Value::Null),
        Err(_) => {
            let reference = artifacts::ArtifactRef::parse(artifact_ref)?;
            let artifact =
                artifacts::get_artifact_metadata_on(connection, bear_id, reference.as_str())
                    .await?;
            if artifact.lifecycle != artifacts::ArtifactLifecycle::Finalized
                || artifact.storage_kind != ArtifactStorageKind::DbText
                || artifact
                    .expires_at
                    .is_some_and(|expires| expires <= time::OffsetDateTime::now_utc())
            {
                return Err(artifact_denied());
            }
            let id = artifact
                .metadata
                .get("legacy_tool_output_id")
                .and_then(Value::as_str)
                .and_then(|value| Uuid::parse_str(value).ok())
                .ok_or_else(artifact_denied)?;
            (id, artifact.metadata)
        }
    };
    let row = sqlx::query_as!(
        ToolOutputArtifactSelectRow,
        r"
        SELECT id, tool_call_id, tool_name, source, content_text, content_json, metadata
        FROM tool_output_artifacts
        WHERE id = $1 AND bear_id = $2 AND session_id = $3
        ",
        id,
        bear_id,
        session_id
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(|err| DenError::Database(format!("read tool output artifact: {err}")))?
    .ok_or_else(|| {
        DenError::NotFound("tool output artifact not found for this session".to_string())
    })?;

    Ok((row, registry_metadata))
}

fn render_tool_output(
    row: ToolOutputArtifactSelectRow,
    offset: usize,
    limit_chars: usize,
) -> Result<ToolOutputArtifactRead, DenError> {
    let content = row
        .content_text
        .or_else(|| {
            row.content_json.map(|mut value| {
                // Project only after authorization; storage metadata remains private and intact.
                if let Some(object) = value.as_object_mut() {
                    object.remove("den_context_dependencies");
                    object.remove("den_tool_output_owner");
                }
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
            })
        })
        .unwrap_or_default();
    let total_chars = content.chars().count();
    let limit_chars = limit_chars.clamp(1, 24_000);
    let start = offset.min(total_chars);
    let slice = content
        .chars()
        .skip(start)
        .take(limit_chars)
        .collect::<String>();
    let truncated = start + slice.chars().count() < total_chars;
    Ok(ToolOutputArtifactRead {
        id: row.id,
        artifact_ref: format!("tool-output://{}", row.id),
        tool_call_id: row.tool_call_id,
        tool_name: row.tool_name,
        source: row.source,
        content: slice,
        offset: start,
        limit_chars,
        total_chars,
        truncated,
        metadata: row.metadata,
    })
}
