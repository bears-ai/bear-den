//! Atomic terminal settlement, with revocable output authority for protected event bodies.
use super::{
    transitions::append_focused_run_transition_on, FinishRunResult, TurnRunRow, TurnRunState,
};
use bearwire_protocol::lifecycle::FocusedExecutionTransitionReason;
use den_core::DenError;
use den_service::conversation::events::ConversationOutputProtection;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;

pub async fn complete_run(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: Option<&str>,
    data: Value,
) -> Result<Option<FinishRunResult>, DenError> {
    complete_run_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn complete_run_with_output_protection(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: Option<&str>,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    finish_run(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        TurnRunState::Completed,
        FocusedExecutionTransitionReason::RunCompleted,
        "run.completed",
        terminal_reason,
        data,
        protection,
    )
    .await
}

pub async fn fail_run(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
) -> Result<Option<FinishRunResult>, DenError> {
    fail_run_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn fail_run_with_output_protection(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    fail_run_with_transition_reason_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        FocusedExecutionTransitionReason::RunFailed,
        protection,
    )
    .await
}

pub async fn fail_run_with_transition_reason(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    transition_reason: FocusedExecutionTransitionReason,
) -> Result<Option<FinishRunResult>, DenError> {
    fail_run_with_transition_reason_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        transition_reason,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn fail_run_with_transition_reason_with_output_protection(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    transition_reason: FocusedExecutionTransitionReason,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    finish_run(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        TurnRunState::Failed,
        transition_reason,
        "run.failed",
        Some(terminal_reason),
        data,
        protection,
    )
    .await
}

pub async fn cancel_run(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
) -> Result<Option<FinishRunResult>, DenError> {
    cancel_run_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn cancel_run_with_output_protection(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    cancel_run_with_transition_reason_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        FocusedExecutionTransitionReason::RunCancelled,
        protection,
    )
    .await
}

pub async fn cancel_run_with_transition_reason(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    transition_reason: FocusedExecutionTransitionReason,
) -> Result<Option<FinishRunResult>, DenError> {
    cancel_run_with_transition_reason_with_output_protection(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        terminal_reason,
        data,
        transition_reason,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn cancel_run_with_transition_reason_with_output_protection(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    terminal_reason: &str,
    data: Value,
    transition_reason: FocusedExecutionTransitionReason,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    finish_run(
        pool,
        session_id,
        run_id,
        bear_id,
        user_id,
        TurnRunState::Cancelled,
        transition_reason,
        "run.cancelled",
        Some(terminal_reason),
        data,
        protection,
    )
    .await
}

async fn finish_run(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    state: TurnRunState,
    transition_reason: FocusedExecutionTransitionReason,
    event_type: &'static str,
    terminal_reason: Option<&str>,
    mut data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    if !data.is_object() && !data.is_null() {
        return Err(DenError::ValidationError(
            "Terminal event data must be an object.".into(),
        ));
    }
    protection.protect_metadata(&mut data)?;
    if let Some(object) = data.as_object_mut() {
        // The event writer attaches dependencies to the storage envelope, not public event data.
        object.remove("den_context_dependencies");
    }
    // This scalar has no dependency envelope and survives erasure as control audit.
    // Provider/error details belong only in the guarded, dependency-marked event body.
    let terminal_reason = if protection.is_protected() {
        terminal_reason.map(|_| state.as_str())
    } else {
        terminal_reason
    };
    if let Some(authority) = protection.authority_for_write()? {
        authority.require_destination(bear_id, Some(user_id), None)?;
        let session_id = session_id.to_owned();
        let run_id = run_id.to_owned();
        let terminal_reason = terminal_reason.map(str::to_owned);
        let protection = protection.clone();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    finish_run_on(
                        connection,
                        &session_id,
                        &run_id,
                        bear_id,
                        user_id,
                        state,
                        transition_reason,
                        event_type,
                        terminal_reason.as_deref(),
                        data,
                        &protection,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let result = finish_run_on(
        &mut tx,
        session_id,
        run_id,
        bear_id,
        user_id,
        state,
        transition_reason,
        event_type,
        terminal_reason,
        data,
        protection,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn finish_run_on(
    connection: &mut PgConnection,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    state: TurnRunState,
    transition_reason: FocusedExecutionTransitionReason,
    event_type: &'static str,
    terminal_reason: Option<&str>,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    let obligation_state = state
        .terminal_obligation_state()
        .expect("typed terminal method supplies a terminal state");
    let mut event = bearwire_protocol::wire::BearWireEvent::ephemeral(event_type, data);
    event.bear_id = Some(bear_id.to_string());
    event.human_id = Some(user_id.to_string());
    event.session_id = Some(session_id.to_string());
    event.run_id = Some(run_id.to_string());
    let settlement_state = obligation_state.as_str();
    let Some(run) = sqlx::query_as!(
        TurnRunRow,
        r#"
        SELECT id, run_id, session_id, bear_id, user_id, state,
               terminal_reason AS "terminal_reason?", created_at, updated_at,
               completed_at AS "completed_at?"
        FROM turn_runs
        WHERE run_id = $1 AND session_id = $2
        FOR UPDATE
        "#,
        run_id,
        session_id,
    )
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(None);
    };
    if run.bear_id != bear_id || run.user_id != user_id {
        return Err(DenError::Authorization(
            "Terminal run destination does not match its owner.".into(),
        ));
    }
    let previous_state = run.state_value()?;
    if previous_state.is_terminal() {
        return Ok(None);
    }
    let claimed = sqlx::query!(
        r#"
        UPDATE turn_runs
        SET state = $2,
            terminal_reason = $3,
            updated_at = NOW(),
            completed_at = COALESCE(completed_at, NOW())
        WHERE run_id = $1
          AND session_id = $4
          AND state NOT IN ('completed','failed','cancelled')
        "#,
        run_id,
        state.as_str(),
        terminal_reason,
        session_id,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected()
        == 1;
    if !claimed {
        return Ok(None);
    }
    let settled_obligations = sqlx::query!(
        r#"
        UPDATE turn_obligations
        SET state = $2,
            completed_at = COALESCE(completed_at, NOW()),
            updated_at = NOW()
        WHERE run_id = $1
          AND state IN ('requested','waiting_for_client','result_received')
        "#,
        run_id,
        settlement_state,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    let settled_steps = sqlx::query!(
        r#"
        UPDATE turn_steps
        SET state = $2,
            closed_at = COALESCE(closed_at, NOW())
        WHERE run_id = $1
          AND state IN ('streaming_model','waiting_for_client','ready_to_continue')
        "#,
        run_id,
        settlement_state,
    )
    .execute(&mut *connection)
    .await?
    .rows_affected();
    append_focused_run_transition_on(
        connection,
        &run,
        previous_state,
        state,
        0,
        Some(transition_reason),
    )
    .await?;
    event.data["settled_obligations"] = serde_json::json!(settled_obligations);
    event.data["settled_steps"] = serde_json::json!(settled_steps);
    let terminal_event = crate::bearwire_events::append_bearwire_event_on_with_output_protection(
        connection,
        session_id,
        Some(bear_id),
        Some(user_id),
        event,
        protection,
    )
    .await?;
    Ok(Some(FinishRunResult {
        settled_obligations,
        settled_steps,
        event_sequence: terminal_event.sequence_no,
    }))
}
