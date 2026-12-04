//! Runtime-derived bodies are erased in place; obligation identities and dedup audit survive.
use super::ErasureScope;
use den_core::DenError;
use sqlx::PgConnection;

pub(super) async fn clean_on(
    connection: &mut PgConnection,
    scope: &ErasureScope<'_>,
) -> Result<(), DenError> {
    let bear_id = scope.bear_id.as_uuid();
    let bear_text = scope.bear_id.to_string();
    sqlx::query!(
        r"UPDATE turn_obligations o
          SET request_payload = $4::jsonb,
              result_payload = CASE WHEN o.result_payload IS NULL THEN NULL::jsonb ELSE $4::jsonb END,
              updated_at = NOW()
          FROM turn_runs r
          WHERE o.run_id = r.run_id AND r.bear_id = $1
            AND EXISTS (
                SELECT 1 FROM jsonb_array_elements(
                    CASE WHEN jsonb_typeof(o.request_payload->'den_context_dependencies'->'personal_facts') = 'array'
                         THEN o.request_payload->'den_context_dependencies'->'personal_facts'
                         ELSE '[]'::jsonb END
                    || CASE WHEN jsonb_typeof(o.result_payload->'den_context_dependencies'->'personal_facts') = 'array'
                            THEN o.result_payload->'den_context_dependencies'->'personal_facts'
                            ELSE '[]'::jsonb END
                ) d WHERE d->>'bear_id' = $2 AND d->>'fact_id' = ANY($3)
            )",
        bear_id, bear_text, scope.fact_ids, scope.tombstone,
    ).execute(&mut *connection).await?;
    sqlx::query!(
        r"UPDATE turn_obligation_results result
          SET payload_json = $4
          FROM turn_runs r
          WHERE result.run_id = r.run_id AND r.bear_id = $1
            AND EXISTS (
                SELECT 1 FROM jsonb_array_elements(
                    CASE WHEN jsonb_typeof(result.payload_json->'den_context_dependencies'->'personal_facts') = 'array'
                         THEN result.payload_json->'den_context_dependencies'->'personal_facts'
                         ELSE '[]'::jsonb END
                ) d WHERE d->>'bear_id' = $2 AND d->>'fact_id' = ANY($3)
            )",
        bear_id, bear_text, scope.fact_ids, scope.tombstone,
    ).execute(&mut *connection).await?;
    // Either root marker protects the whole output copy, including an unmarked body twin.
    sqlx::query!(
        r"UPDATE tool_output_artifacts a
          SET metadata = $4, content_text = '', content_json = $4, content_bytes = 0
          WHERE a.bear_id = $1
            AND EXISTS (
                SELECT 1 FROM jsonb_array_elements(
                    CASE WHEN jsonb_typeof(a.metadata->'den_context_dependencies'->'personal_facts') = 'array'
                         THEN a.metadata->'den_context_dependencies'->'personal_facts'
                         ELSE '[]'::jsonb END
                    || CASE WHEN jsonb_typeof(a.content_json->'den_context_dependencies'->'personal_facts') = 'array'
                            THEN a.content_json->'den_context_dependencies'->'personal_facts'
                            ELSE '[]'::jsonb END
                ) d WHERE d->>'bear_id' = $2 AND d->>'fact_id' = ANY($3)
            )",
        bear_id, bear_text, scope.fact_ids, scope.tombstone,
    ).execute(&mut *connection).await?;
    Ok(())
}
