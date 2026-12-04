//! Client-result persistence and same-connection transaction entry points.
use super::{DenError, OffsetDateTime, PgConnection, PgPool, Serialize, Uuid};
use base64::Engine as _;
use sha2::{Digest, Sha256};
use sqlx::Acquire;

#[derive(Debug, Clone, Serialize)]
pub struct TurnObligationResultRow {
    pub id: Uuid,
    pub run_id: String,
    pub obligation_kind: String,
    pub obligation_id: String,
    pub result_hash: String,
    pub payload_json: serde_json::Value,
    pub turn_step_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TurnObligationResultRecord {
    Inserted { row: TurnObligationResultRow },
    DuplicateIdentical { row: TurnObligationResultRow },
    DuplicateConflict { existing_hash: String },
}

/// Typed Den-owned policy change requested by one authenticated Bear-admin
/// permission result. The conversation, member and bound hat are locked again
/// inside the winning-result transaction; caller-supplied labels grant nothing.
#[derive(Debug, Clone)]
pub struct WorkspacePermissionGrant {
    pub bear_id: den_core::ids::BearId,
    pub conversation_id: Uuid,
    pub actor: den_core::ids::UserId,
    pub action: den_service::bears::hats::access::ReadOnlyWorkspaceAction,
    pub root: den_service::bears::hats::access::WorkspaceRoot,
}

fn result_hash(payload: &serde_json::Value) -> Result<String, DenError> {
    let bytes = serde_json::to_vec(payload).map_err(|err| {
        DenError::System(format!("serialize BearWire client result failed: {err}"))
    })?;
    let digest = Sha256::digest(&bytes);
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest))
}

pub async fn existing_client_result_for_payload(
    pool: &PgPool,
    run_id: &str,
    obligation_kind: &str,
    obligation_id: &str,
    payload_json: &serde_json::Value,
) -> Result<Option<TurnObligationResultRecord>, DenError> {
    let mut connection = pool.acquire().await?;
    existing_client_result_for_payload_on(
        &mut connection,
        run_id,
        obligation_kind,
        obligation_id,
        payload_json,
    )
    .await
}

pub async fn existing_client_result_for_payload_on(
    connection: &mut PgConnection,
    run_id: &str,
    obligation_kind: &str,
    obligation_id: &str,
    payload_json: &serde_json::Value,
) -> Result<Option<TurnObligationResultRecord>, DenError> {
    let Some(row) = sqlx::query_as!(
        TurnObligationResultRow,
        r#"
        SELECT id, run_id, obligation_kind, obligation_id, result_hash,
               payload_json AS "payload_json: serde_json::Value",
               turn_step_id AS "turn_step_id?", created_at
        FROM turn_obligation_results
        WHERE run_id = $1 AND obligation_kind = $2 AND obligation_id = $3
        "#,
        run_id,
        obligation_kind,
        obligation_id,
    )
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(None);
    };
    if row.result_hash == result_hash(payload_json)? {
        Ok(Some(TurnObligationResultRecord::DuplicateIdentical { row }))
    } else {
        Ok(Some(TurnObligationResultRecord::DuplicateConflict {
            existing_hash: row.result_hash,
        }))
    }
}

pub async fn record_client_result(
    pool: &PgPool,
    run_id: &str,
    obligation_kind: &str,
    obligation_id: &str,
    payload_json: serde_json::Value,
) -> Result<TurnObligationResultRecord, DenError> {
    record_client_result_for_step(
        pool,
        run_id,
        None,
        obligation_kind,
        obligation_id,
        payload_json,
    )
    .await
}

pub enum ClaimedToolResultRecord {
    ClaimRejected,
    Recorded(TurnObligationResultRecord),
}

pub async fn record_claimed_tool_result_for_step(
    pool: &PgPool,
    run_id: &str,
    turn_step_id: Option<Uuid>,
    obligation_id: Uuid,
    tool_call_id: &str,
    attempt_token_hash: &str,
    payload_json: serde_json::Value,
) -> Result<ClaimedToolResultRecord, DenError> {
    if payload_json.is_object() || payload_json.is_null() {
        den_core::context_dependencies::require_unrestricted_metadata(&payload_json)?;
    }
    let mut connection = pool.acquire().await?;
    record_claimed_tool_result_for_step_on(
        &mut connection,
        run_id,
        turn_step_id,
        obligation_id,
        tool_call_id,
        attempt_token_hash,
        payload_json,
    )
    .await
}

pub async fn record_claimed_tool_result_for_step_on(
    connection: &mut PgConnection,
    run_id: &str,
    turn_step_id: Option<Uuid>,
    obligation_id: Uuid,
    tool_call_id: &str,
    attempt_token_hash: &str,
    payload_json: serde_json::Value,
) -> Result<ClaimedToolResultRecord, DenError> {
    let mut tx = (&mut *connection).begin().await?;
    let claimed = sqlx::query_scalar!(
        r#"
        UPDATE turn_obligations
        SET state = 'result_received', result_payload = $4, updated_at = NOW()
        WHERE id = $1
          AND run_id = $2
          AND tool_call_id = $3
          AND kind = 'tool_result'
          AND state = 'waiting_for_client'
          AND lease_attempt_token_hash = $5
          AND lease_expires_at > NOW()
        RETURNING id
        "#,
        obligation_id,
        run_id,
        tool_call_id,
        &payload_json,
        attempt_token_hash,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if claimed.is_none() {
        tx.rollback().await?;
        return Ok(ClaimedToolResultRecord::ClaimRejected);
    }

    let hash = result_hash(&payload_json)?;
    let inserted = sqlx::query_as!(
        TurnObligationResultRow,
        r#"
        INSERT INTO turn_obligation_results (
            run_id, turn_step_id, obligation_kind, obligation_id, result_hash, payload_json
        ) VALUES ($1, $2, 'tool', $3, $4, $5)
        ON CONFLICT (run_id, obligation_kind, obligation_id) DO NOTHING
        RETURNING id, run_id, obligation_kind, obligation_id, result_hash,
                  payload_json AS "payload_json: serde_json::Value",
                  turn_step_id AS "turn_step_id?", created_at
        "#,
        run_id,
        turn_step_id,
        tool_call_id,
        &hash,
        &payload_json,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let record = if let Some(row) = inserted {
        TurnObligationResultRecord::Inserted { row }
    } else {
        let row = sqlx::query_as!(
            TurnObligationResultRow,
            r#"
            SELECT id, run_id, obligation_kind, obligation_id, result_hash,
                   payload_json AS "payload_json: serde_json::Value",
                   turn_step_id AS "turn_step_id?", created_at
            FROM turn_obligation_results
            WHERE run_id = $1 AND obligation_kind = 'tool' AND obligation_id = $2
            "#,
            run_id,
            tool_call_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        if row.result_hash == hash {
            TurnObligationResultRecord::DuplicateIdentical { row }
        } else {
            TurnObligationResultRecord::DuplicateConflict {
                existing_hash: row.result_hash,
            }
        }
    };
    tx.commit().await?;
    Ok(ClaimedToolResultRecord::Recorded(record))
}

/// Claim only an open permission obligation and its active run, then persist
/// the result together with the workspace grant. Competing/late decisions
/// cannot persist a grant; a failed hat-policy write rolls the result back.
pub async fn record_permission_result_with_workspace_grant(
    pool: &PgPool,
    run_id: &str,
    session_id: &str,
    obligation_id: Uuid,
    permission_id: &str,
    turn_step_id: Option<Uuid>,
    payload_json: serde_json::Value,
    grant: &WorkspacePermissionGrant,
) -> Result<Option<TurnObligationResultRecord>, DenError> {
    if payload_json.is_object() || payload_json.is_null() {
        den_core::context_dependencies::require_unrestricted_metadata(&payload_json)?;
    }
    let mut connection = pool.acquire().await?;
    record_permission_result_with_workspace_grant_on(
        &mut connection,
        run_id,
        session_id,
        obligation_id,
        permission_id,
        turn_step_id,
        payload_json,
        grant,
    )
    .await
}

pub async fn record_permission_result_with_workspace_grant_on(
    connection: &mut PgConnection,
    run_id: &str,
    session_id: &str,
    obligation_id: Uuid,
    permission_id: &str,
    turn_step_id: Option<Uuid>,
    payload_json: serde_json::Value,
    grant: &WorkspacePermissionGrant,
) -> Result<Option<TurnObligationResultRecord>, DenError> {
    let mut tx = (&mut *connection).begin().await?;
    let active = sqlx::query_scalar!(
        "SELECT id FROM turn_runs WHERE run_id = $1 AND session_id = $2
           AND bear_id = $3 AND user_id = $4
           AND state IN ('accepted', 'running', 'waiting_for_client', 'continuing')
         FOR UPDATE",
        run_id,
        session_id,
        grant.bear_id.as_uuid(),
        grant.actor.get(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    let waiting = sqlx::query_scalar!(
        "SELECT id FROM turn_obligations WHERE id = $1 AND run_id = $2
           AND session_id = $3 AND permission_id = $4
           AND kind = 'permission_decision'
           AND expected_responder_action = 'permission_decision'
           AND state IN ('requested', 'waiting_for_client')
         FOR UPDATE",
        obligation_id,
        run_id,
        session_id,
        permission_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if waiting.is_none() {
        return Ok(None);
    }
    let hash = result_hash(&payload_json)?;
    let inserted = sqlx::query_as!(
        TurnObligationResultRow,
        r#"
        INSERT INTO turn_obligation_results (
            run_id, turn_step_id, obligation_kind, obligation_id, result_hash, payload_json
        ) VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (run_id, obligation_kind, obligation_id) DO NOTHING
        RETURNING id, run_id, obligation_kind, obligation_id, result_hash,
                  payload_json AS "payload_json: serde_json::Value",
                  turn_step_id AS "turn_step_id?", created_at
        "#,
        run_id,
        turn_step_id,
        "permission",
        permission_id,
        &hash,
        &payload_json,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = inserted else {
        tx.rollback().await?;
        return existing_client_result_for_payload_on(
            connection,
            run_id,
            "permission",
            permission_id,
            &payload_json,
        )
        .await?
        .map(Some)
        .ok_or_else(|| {
            DenError::System("competing permission result disappeared before comparison".into())
        });
    };
    den_service::bears::hats::access::grant_workspace_read_for_own_conversation_in_tx(
        &mut tx,
        grant.bear_id,
        grant.conversation_id,
        grant.actor,
        grant.action,
        &grant.root,
    )
    .await?;
    tx.commit().await?;
    Ok(Some(TurnObligationResultRecord::Inserted { row }))
}

pub async fn record_client_result_for_step(
    pool: &PgPool,
    run_id: &str,
    turn_step_id: Option<Uuid>,
    obligation_kind: &str,
    obligation_id: &str,
    payload_json: serde_json::Value,
) -> Result<TurnObligationResultRecord, DenError> {
    if payload_json.is_object() || payload_json.is_null() {
        den_core::context_dependencies::require_unrestricted_metadata(&payload_json)?;
    }
    let mut connection = pool.acquire().await?;
    record_client_result_for_step_on(
        &mut connection,
        run_id,
        turn_step_id,
        obligation_kind,
        obligation_id,
        payload_json,
    )
    .await
}

pub async fn record_client_result_for_step_on(
    connection: &mut PgConnection,
    run_id: &str,
    turn_step_id: Option<Uuid>,
    obligation_kind: &str,
    obligation_id: &str,
    payload_json: serde_json::Value,
) -> Result<TurnObligationResultRecord, DenError> {
    let hash = result_hash(&payload_json)?;
    let inserted = sqlx::query_as!(
        TurnObligationResultRow,
        r#"
        INSERT INTO turn_obligation_results (
            run_id, turn_step_id, obligation_kind, obligation_id, result_hash, payload_json
        ) VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (run_id, obligation_kind, obligation_id) DO NOTHING
        RETURNING id, run_id, obligation_kind, obligation_id, result_hash,
                  payload_json AS "payload_json: serde_json::Value",
                  turn_step_id AS "turn_step_id?", created_at
        "#,
        run_id,
        turn_step_id,
        obligation_kind,
        obligation_id,
        &hash,
        &payload_json,
    )
    .fetch_optional(&mut *connection)
    .await?;
    if let Some(row) = inserted {
        return Ok(TurnObligationResultRecord::Inserted { row });
    }

    let row = sqlx::query_as!(
        TurnObligationResultRow,
        r#"
        SELECT id, run_id, obligation_kind, obligation_id, result_hash,
               payload_json AS "payload_json: serde_json::Value",
               turn_step_id AS "turn_step_id?", created_at
        FROM turn_obligation_results
        WHERE run_id = $1 AND obligation_kind = $2 AND obligation_id = $3
        "#,
        run_id,
        obligation_kind,
        obligation_id,
    )
    .fetch_one(&mut *connection)
    .await?;
    if row.result_hash == hash {
        Ok(TurnObligationResultRecord::DuplicateIdentical { row })
    } else {
        Ok(TurnObligationResultRecord::DuplicateConflict {
            existing_hash: row.result_hash,
        })
    }
}

pub async fn client_result_count_for_run_kind(
    pool: &PgPool,
    run_id: &str,
    obligation_kind: &str,
) -> Result<i64, DenError> {
    let count = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM turn_obligation_results
        WHERE run_id = $1 AND obligation_kind = $2
        "#,
        run_id,
        obligation_kind,
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}
