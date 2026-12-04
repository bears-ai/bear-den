//! Scrub derived registry metadata and its actual DB body, without deleting evidence locators.
use super::ErasureScope;
use den_core::DenError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(test)]
#[path = "../tests/erasure_artifacts.rs"]
mod tests;

#[derive(Debug, Default)]
pub(super) struct CleanupCounts {
    pub artifact_records: u64,
    pub json_payloads: u64,
    pub links: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ToolOutputOwner {
    bear_id: Uuid,
    user_id: i32,
    conversation_id: Uuid,
}

// Only parsed, value-free locators survive; copying arbitrary old metadata would
// preserve tool results, titles, or malformed locator fields containing the name.
fn metadata_tombstone(metadata: &Value, tombstone: &Value) -> Value {
    let mut redacted = tombstone.clone();
    if let Some(id) = metadata
        .get("legacy_tool_output_id")
        .and_then(|value| serde_json::from_value::<Uuid>(value.clone()).ok())
    {
        redacted["legacy_tool_output_id"] = serde_json::json!(id);
    }
    if let Some(owner) = metadata
        .get("den_tool_output_owner")
        .and_then(|value| serde_json::from_value::<ToolOutputOwner>(value.clone()).ok())
    {
        redacted["den_tool_output_owner"] = serde_json::json!(owner);
    }
    redacted
}

pub(super) async fn clean_on(
    connection: &mut PgConnection,
    scope: &ErasureScope<'_>,
) -> Result<CleanupCounts, DenError> {
    let bear_id = scope.bear_id.as_uuid();
    let bear_text = scope.bear_id.to_string();
    // A registry marker covers its body even when the duplicate payload is not
    // separately marked. A body-only marker must also be found before deleting it.
    let artifacts = sqlx::query!(
        r#"SELECT a.id AS "id!", a.metadata AS "metadata!"
           FROM artifacts a
           LEFT JOIN artifact_json_payloads p ON p.artifact_id = a.id
           WHERE a.bear_id = $1
             AND EXISTS (
                 SELECT 1 FROM jsonb_array_elements(
                     CASE WHEN jsonb_typeof(a.metadata->'den_context_dependencies'->'personal_facts') = 'array'
                          THEN a.metadata->'den_context_dependencies'->'personal_facts'
                          ELSE '[]'::jsonb END
                     || CASE WHEN jsonb_typeof(p.payload->'den_context_dependencies'->'personal_facts') = 'array'
                             THEN p.payload->'den_context_dependencies'->'personal_facts'
                             ELSE '[]'::jsonb END
                 ) d WHERE d->>'bear_id' = $2 AND d->>'fact_id' = ANY($3)
             )
           ORDER BY a.id FOR UPDATE OF a"#,
        bear_id, bear_text, scope.fact_ids,
    ).fetch_all(&mut *connection).await?;
    let mut counts = CleanupCounts::default();
    for artifact in artifacts {
        let metadata = metadata_tombstone(&artifact.metadata, scope.tombstone);
        counts.json_payloads += sqlx::query!(
            r"DELETE FROM artifact_json_payloads p USING artifacts a
              WHERE p.artifact_id = a.id AND a.id = $1 AND a.bear_id = $2",
            artifact.id,
            bear_id,
        )
        .execute(&mut *connection)
        .await?
        .rows_affected();
        // Lifecycle/retention and storage keys are evidence locators, not an erase
        // grant for external bytes. In particular Cabinet-retained refs stay intact.
        counts.artifact_records += sqlx::query!(
            r"UPDATE artifacts
              SET title = NULL, summary = NULL, content_type = NULL,
                  provenance = '{}'::jsonb, metadata = $3,
                  content_bytes = CASE WHEN storage_kind = 'db_text' THEN 0 ELSE content_bytes END,
                  content_sha256 = CASE WHEN storage_kind = 'db_text' THEN NULL ELSE content_sha256 END,
                  updated_at = NOW()
              WHERE id = $1 AND bear_id = $2",
            artifact.id,
            bear_id,
            metadata,
        ).execute(&mut *connection).await?.rows_affected();
    }
    // Link-only dependency marks do not imply that the linked human-authored body
    // is derived. Retain the relationship and scrub only the marked link metadata.
    counts.links = sqlx::query!(
        r"UPDATE artifact_links l SET metadata = $4
          FROM artifacts a
          WHERE l.artifact_id = a.id AND a.bear_id = $1
            AND EXISTS (
                SELECT 1 FROM jsonb_array_elements(
                    CASE WHEN jsonb_typeof(l.metadata->'den_context_dependencies'->'personal_facts') = 'array'
                         THEN l.metadata->'den_context_dependencies'->'personal_facts'
                         ELSE '[]'::jsonb END
                ) d WHERE d->>'bear_id' = $2 AND d->>'fact_id' = ANY($3)
            )",
        bear_id, bear_text, scope.fact_ids, scope.tombstone,
    ).execute(&mut *connection).await?.rows_affected();
    Ok(counts)
}
