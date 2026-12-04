//! Connection-local settlement operations; SQL stays identical to the obligation APIs.
use crate::{
    turn_obligations::TurnObligationRow,
    turn_steps::{TurnStepRow, TurnStepState},
};
use den_core::DenError;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn mark_claimed_result_received_on(
    connection: &mut PgConnection,
    obligation_id: Uuid,
    attempt_token_hash: &str,
    result_payload: Value,
) -> Result<Option<TurnObligationRow>, DenError> {
    let row = sqlx::query_as!(
        TurnObligationRow,
        r#"
        UPDATE turn_obligations
        SET state = 'result_received',
            result_payload = $3,
            updated_at = NOW()
        WHERE id = $1
          AND state = 'waiting_for_client'
          AND lease_attempt_token_hash = $2
          AND lease_expires_at > NOW()
        RETURNING id, run_id, session_id, kind, expected_responder_action,
                  tool_call_id, permission_id, responder_ref_id, state, turn_step_id,
                  request_payload, result_payload, created_at, updated_at, completed_at,
                  lease_attempt_token_hash, claimed_at, lease_expires_at
        "#,
        obligation_id,
        attempt_token_hash,
        result_payload,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}

pub(crate) async fn mark_result_received_on(
    connection: &mut PgConnection,
    obligation_id: Uuid,
    result_payload: Value,
) -> Result<Option<TurnObligationRow>, DenError> {
    let row = sqlx::query_as!(TurnObligationRow,
        r#"
        UPDATE turn_obligations
        SET state = 'result_received',
            result_payload = $2,
            updated_at = NOW()
        WHERE id = $1
          AND state IN ('requested','waiting_for_client','result_received')
        RETURNING id, run_id, session_id, kind, expected_responder_action,
                  tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
                  created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        "#,
        obligation_id,
        result_payload,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}

pub(crate) async fn promote_workspace_grant_permission_to_tool_result_on(
    connection: &mut PgConnection,
    obligation_id: Uuid,
    result_payload: Value,
) -> Result<Option<TurnObligationRow>, DenError> {
    let row = sqlx::query_as!(TurnObligationRow,
        r#"
        UPDATE turn_obligations
        SET kind = 'tool_result',
            expected_responder_action = 'tool_result',
            state = 'waiting_for_client',
            result_payload = $2,
            request_payload = jsonb_set(
                jsonb_set(request_payload, '{approval_required}', 'false'::jsonb, true),
                '{permission_granted}', 'true'::jsonb, true
            ),
            updated_at = NOW()
        WHERE id = $1
          AND kind = 'permission_decision'
          AND expected_responder_action = 'permission_decision'
          AND state IN ('requested','waiting_for_client','result_received')
          AND tool_call_id IS NOT NULL
        RETURNING id, run_id, session_id, kind, expected_responder_action,
                  tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
                  created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        "#,
        obligation_id,
        result_payload,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}

pub(crate) async fn mark_waiting_for_tool_result_on(
    connection: &mut PgConnection,
    obligation_id: Uuid,
) -> Result<Option<TurnObligationRow>, DenError> {
    let row = sqlx::query_as!(TurnObligationRow,
        r#"
        UPDATE turn_obligations
        SET kind = 'tool_result',
            expected_responder_action = 'tool_result',
            state = 'waiting_for_client',
            request_payload = jsonb_set(
                jsonb_set(request_payload, '{approval_required}', 'false'::jsonb, true),
                '{permission_granted}', 'true'::jsonb,
                true
            ),
            updated_at = NOW()
        WHERE id = $1
          AND state IN ('requested','waiting_for_client','result_received')
          AND tool_call_id IS NOT NULL
        RETURNING id, run_id, session_id, kind, expected_responder_action,
                  tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
                  created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        "#,
        obligation_id,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}

pub(crate) async fn mark_continued_on(
    connection: &mut PgConnection,
    obligation_id: Uuid,
) -> Result<Option<TurnObligationRow>, DenError> {
    let row = sqlx::query_as!(TurnObligationRow,
        r#"
        UPDATE turn_obligations
        SET state = 'continued',
            completed_at = COALESCE(completed_at, NOW()),
            updated_at = NOW()
        WHERE id = $1
          AND state IN ('result_received','continued')
        RETURNING id, run_id, session_id, kind, expected_responder_action,
                  tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
                  created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        "#,
        obligation_id,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}

pub(crate) async fn open_client_obligations_for_step_on(
    connection: &mut PgConnection,
    turn_step_id: Uuid,
) -> Result<Vec<TurnObligationRow>, DenError> {
    let rows = sqlx::query_as!(TurnObligationRow,
        r#"
        SELECT id, run_id, session_id, kind, expected_responder_action,
               tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
               created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        FROM turn_obligations
        WHERE turn_step_id = $1
          AND state IN ('requested','waiting_for_client')
        ORDER BY created_at ASC, id ASC
        "#,
        turn_step_id,
    )
    .fetch_all(&mut *connection)
    .await?;
    Ok(rows)
}

pub(crate) async fn open_client_obligations_for_run_on(
    connection: &mut PgConnection,
    run_id: &str,
) -> Result<Vec<TurnObligationRow>, DenError> {
    let rows = sqlx::query_as!(TurnObligationRow,
        r#"
        SELECT id, run_id, session_id, kind, expected_responder_action,
               tool_call_id, permission_id, NULL::text AS "responder_ref_id?", state, turn_step_id, request_payload, result_payload,
               created_at, updated_at, completed_at, lease_attempt_token_hash, claimed_at, lease_expires_at
        FROM turn_obligations
        WHERE run_id = $1
          AND state IN ('requested','waiting_for_client')
        ORDER BY created_at ASC, id ASC
        "#,
        run_id,
    )
    .fetch_all(&mut *connection)
    .await?;
    Ok(rows)
}

pub(crate) async fn transition_step_on(
    connection: &mut PgConnection,
    turn_step_id: Uuid,
    state: TurnStepState,
) -> Result<Option<TurnStepRow>, DenError> {
    let terminal = state.is_terminal();
    let row = sqlx::query_as!(
        TurnStepRow,
        r"
        UPDATE turn_steps
        SET state = $2,
            closed_at = CASE WHEN $3 THEN COALESCE(closed_at, NOW()) ELSE closed_at END
        WHERE id = $1
        RETURNING id, run_id, step_index, state, provider_response_id, opened_at, closed_at
        ",
        turn_step_id,
        state.as_str(),
        terminal
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row)
}
