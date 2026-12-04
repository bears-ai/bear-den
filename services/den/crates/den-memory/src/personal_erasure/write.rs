use den_core::context_dependencies::ContextDependencies;
use serde_json::{json, Value};
use sqlx::SqliteConnection;

use super::{denied, AuthenticatedUserEntity, DenError, Expected, PersonalCandidateId, Uuid};
use crate::{personal_candidates::setting_inside, personal_facts::publication};

pub(super) async fn ensure_reviewed(
    connection: &mut SqliteConnection,
    bear_id: &str,
    binding: &AuthenticatedUserEntity,
    expected: Expected,
) -> Result<(), DenError> {
    let person = binding.entity_id();
    let head = publication(connection, bear_id, Some(person), None, None)
        .await?
        .map(|row| row.receipt().map(|receipt| receipt.fact_id))
        .transpose()?;
    // Include every terminal state and erased row: candidate identity is a reviewed head,
    // not a pending-list filter. No body is needed to compare the owner's snapshot.
    let latest = sqlx::query_scalar!(
        r"SELECT candidate_id FROM personal_memory_candidates
          WHERE bear_id = ? AND person_entity_id = ? AND fact_type = 'preferred_name'
          ORDER BY sequence_no DESC LIMIT 1",
        bear_id,
        person,
    )
    .fetch_optional(&mut *connection)
    .await?
    .map(|id| {
        Uuid::parse_str(&id)
            .map(PersonalCandidateId)
            .map_err(|_| denied())
    })
    .transpose()?;
    let capture = setting_inside(connection, bear_id, person, binding.authority_generation).await?;
    if head != expected.head
        || latest != expected.latest_candidate
        || capture.revision != expected.capture_revision
    {
        return Err(denied());
    }
    Ok(())
}

pub(super) async fn erase_bodies(
    connection: &mut SqliteConnection,
    bear_id: &str,
    person: &str,
    created_at: &str,
) -> Result<(), DenError> {
    // Do not delete the classification, version chain, ACL history or audit IDs. Empty is
    // canonical absence of a body, never a substitute PreferredName. The ledger supplies
    // permanent typed erasure on reads even if lifecycle fields are later damaged/restored.
    sqlx::query!(
        r"UPDATE memory_records SET content_text = '', invalid_at = COALESCE(invalid_at, ?)
          WHERE bear_id = ? AND memory_id IN (
              SELECT memory_id FROM personal_memory_publications
              WHERE bear_id = ? AND person_entity_id = ? AND fact_type = 'preferred_name'
          )",
        created_at,
        bear_id,
        bear_id,
        person,
    )
    .execute(&mut *connection)
    .await?;
    erase_derived_records(connection, bear_id, person, created_at).await?;
    // Move all raw rows out of the pending-value uniqueness index before clearing bodies;
    // otherwise two published conversation requests could collide on their empty values.
    // Historical withdrawal/review/publication audit is retained rather than rewritten.
    sqlx::query!(
        r"UPDATE personal_memory_candidates SET state = 'withdrawn', value_text = ''
          WHERE bear_id = ? AND person_entity_id = ? AND fact_type = 'preferred_name'",
        bear_id,
        person,
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// The writer has already allocated the erasure ledger boundary. Include every marked
/// derived version/scope referencing this owner's pre-boundary publications, not just heads.
/// No body is selected and no matching text in unrelated notes constitutes a dependency.
async fn erase_derived_records(
    connection: &mut SqliteConnection,
    bear_id: &str,
    person: &str,
    created_at: &str,
) -> Result<(), DenError> {
    let rows = sqlx::query!(
        r#"
        SELECT m.memory_id AS "memory_id!", m.metadata_json AS "metadata_json!"
        FROM memory_records m
        WHERE m.bear_id = ? AND EXISTS (
            SELECT 1 FROM json_each(
                CASE WHEN json_valid(m.metadata_json)
                    THEN CASE WHEN json_type(m.metadata_json,
                        '$.den_context_dependencies.personal_facts') = 'array'
                        THEN json_extract(m.metadata_json, '$.den_context_dependencies.personal_facts')
                        ELSE '[]' END
                    ELSE '[]' END
            ) dependency
            JOIN personal_memory_publications p
              ON lower(CASE WHEN dependency.type = 'object'
                  THEN json_extract(dependency.value, '$.bear_id') END) = p.bear_id
             AND lower(CASE WHEN dependency.type = 'object'
                  THEN json_extract(dependency.value, '$.fact_id') END) = p.memory_id
            WHERE p.bear_id = ? AND p.person_entity_id = ? AND p.fact_type = 'preferred_name'
              AND p.sequence_no < (SELECT next_sequence - 1 FROM bear_sequence WHERE id = 1)
        )
        "#,
        bear_id,
        bear_id,
        person,
    )
    .fetch_all(&mut *connection)
    .await?;
    for row in rows {
        // Rebuild through the typed boundary: keep only qualified dependency locators.
        // Damaged envelopes remain declared and fail closed, never retain arbitrary metadata.
        let dependencies = serde_json::from_str::<Value>(&row.metadata_json)
            .ok()
            .and_then(|metadata| ContextDependencies::from_metadata(&metadata).ok());
        let mut metadata = json!({"den_context_dependencies": null});
        if let Some(dependencies) = dependencies {
            metadata = Value::Null;
            dependencies.attach_to_metadata(&mut metadata)?;
        }
        let metadata = metadata.to_string();
        sqlx::query!(
            r"UPDATE memory_records
              SET content_text = '', metadata_json = ?, invalid_at = COALESCE(invalid_at, ?)
              WHERE bear_id = ? AND memory_id = ?",
            metadata,
            created_at,
            bear_id,
            row.memory_id,
        )
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}
