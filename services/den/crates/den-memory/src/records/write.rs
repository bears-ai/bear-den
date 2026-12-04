use den_core::{context_dependencies::ContextDependencies, DenError};
use serde_json::{json, Value};
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::{
    freshness_trend, lifecycle_status, normalize_salience, BearMemoryStore, MemoryRecordRow,
};
use crate::{
    clock::now_rfc3339,
    personal_candidates::write_transaction,
    personal_facts::{require_current_context_dependencies_on, PersonalFactVersion},
    tools::SqliteMemoryEntryWrite,
    AuthenticatedUserEntity, LogicalMemoryPath, MemorySource,
};

pub(super) async fn next_sequence_on(connection: &mut SqliteConnection) -> Result<i64, DenError> {
    Ok(sqlx::query_scalar!(
        r#"UPDATE bear_sequence SET next_sequence = next_sequence + 1 WHERE id = 1
           RETURNING next_sequence - 1 AS "sequence_no!: i64""#,
    )
    .fetch_one(connection)
    .await?)
}

/// The ordinary and protected append paths share the same insert, with no pool acquisition.
#[allow(clippy::too_many_arguments)]
pub(super) async fn append_record_on(
    connection: &mut SqliteConnection,
    store: &BearMemoryStore,
    logical: &LogicalMemoryPath,
    kind: &str,
    author_profile: &str,
    author_agent_id: Option<&str>,
    content_text: &str,
    metadata_json: &Value,
    visibility: &str,
    salience: &str,
    supersedes_memory_id: Option<&str>,
) -> Result<MemoryRecordRow, DenError> {
    let salience = normalize_salience(salience)?;
    let memory_id = Uuid::new_v4().to_string();
    let sequence_no = next_sequence_on(connection).await?;
    let created_at = now_rfc3339()?;
    let logical_path = logical.to_logical_path();
    let source_kind = logical.source.map(|source| source.kind());
    let source_id = logical.source.map(|source| source.id().to_string());
    let hat_id = logical.hat_id.map(|id| id.to_string());
    let bear_id = store.bear_id().to_string();
    let scope_type = logical.scope_type.as_str();
    let metadata_text = metadata_json.to_string();
    sqlx::query!(
        r"
            INSERT INTO memory_records (
                memory_id, bear_id, sequence_no, scope_type, scope_profile,
                scope_source_kind, scope_source_id, scope_hat_id, kind,
                author_profile, author_agent_id, created_at, content_text, metadata_json,
                visibility, logical_path, work_surface_ref, valid_from, salience, supersedes_memory_id
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ",
        memory_id,
        bear_id,
        sequence_no,
        scope_type,
        logical.scope_profile,
        source_kind,
        source_id,
        hat_id,
        kind,
        author_profile,
        author_agent_id,
        created_at,
        content_text,
        metadata_text,
        visibility,
        logical_path,
        logical.work_surface_ref,
        created_at,
        salience,
        supersedes_memory_id,
    )
    .execute(&mut *connection)
    .await
    .map_err(|e| DenError::System(format!("append memory_record failed: {e}")))?;
    if let Some(superseded) = supersedes_memory_id {
        sqlx::query!(
            "UPDATE memory_records SET invalid_at = COALESCE(invalid_at, ?) WHERE bear_id = ? AND memory_id = ?",
            created_at,
            bear_id,
            superseded,
        )
        .execute(connection)
        .await
        .map_err(|e| DenError::System(format!("invalidate superseded memory_record failed: {e}")))?;
    }
    let lifecycle_status = lifecycle_status(metadata_json, supersedes_memory_id, None);
    let freshness_trend = freshness_trend(&lifecycle_status, None);
    Ok(MemoryRecordRow {
        memory_id,
        sequence_no,
        scope_type: logical.scope_type,
        scope_profile: logical.scope_profile.clone(),
        kind: kind.to_string(),
        content_text: content_text.to_string(),
        logical_path: Some(logical_path),
        work_surface_ref: logical.work_surface_ref.clone(),
        metadata_json: metadata_json.clone(),
        created_at,
        salience: salience.to_string(),
        supersedes_memory_id: supersedes_memory_id.map(str::to_string),
        invalid_at: None,
        lifecycle_status,
        freshness_trend,
    })
}

impl BearMemoryStore {
    /// Append a protected derived note only to a server-verified human conversation.
    /// The caller must enforce current PG membership/source ownership and ordinary role/content
    /// rules first. Never resolve a replacement binding or accept a model-selected source here.
    /// Checks and insertion use one writer transaction, including on one-connection stores.
    pub async fn append_personal_context_record(
        &self,
        binding: &AuthenticatedUserEntity,
        expected_head: Option<PersonalFactVersion>,
        conversation_id: Uuid,
        author_profile: &str,
        entry: SqliteMemoryEntryWrite<'_>,
        dependencies: &ContextDependencies,
    ) -> Result<MemoryRecordRow, DenError> {
        let logical = LogicalMemoryPath::source_local(
            MemorySource::Conversation(conversation_id),
            entry.kind,
        );
        let content = format!("# {}\n\n{}", entry.title, entry.body);
        let mut lifecycle = entry.lifecycle.unwrap_or_else(|| json!({}));
        if let Some(status) = lifecycle.get("status").and_then(Value::as_str) {
            let normalized = super::normalize_lifecycle_status(status)?;
            if let Some(object) = lifecycle.as_object_mut() {
                object.insert("status".into(), json!(normalized));
            }
        }
        let mut metadata = json!({
            "title": entry.title,
            "tags": entry.tags,
            "refs": entry.refs,
            "lifecycle": lifecycle,
            "source": entry.source,
            "author": entry.author,
            "claim_fingerprint": crate::claim_fingerprint::memory_claim_fingerprint(&content),
            "storage": "sqlite",
            "runtime": "native",
        });
        dependencies.attach_to_metadata(&mut metadata)?;
        let actual_dependencies = ContextDependencies::from_metadata(&metadata)?;
        let mut tx = write_transaction(self, binding).await?;
        require_current_context_dependencies_on(
            &mut tx,
            self,
            binding,
            expected_head,
            &actual_dependencies,
        )
        .await?;
        let row = append_record_on(
            &mut tx,
            self,
            &logical,
            entry.kind,
            author_profile,
            None,
            &content,
            &metadata,
            "normal",
            "normal",
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(row)
    }
}
