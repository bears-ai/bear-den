//! Owner-bound staging and authority fences for client settlement.
use super::{
    settlement, turn_obligations, turn_runs, ContextDependencies, ConversationOutputProtection,
    DenError, PermissionResultCoordinatorOutcome, PgPool, ToolResultCoordinatorOutcome, Value,
};

fn prepare_protection(
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_payload: &mut Value,
    protection: &ConversationOutputProtection,
) -> Result<ConversationOutputProtection, DenError> {
    if obligation.run_id != run.run_id || obligation.session_id != run.session_id {
        return Err(DenError::Authorization(
            "Client result destination does not match its run.".into(),
        ));
    }
    let mut protection =
        protection
            .clone()
            .with_context_dependencies(&ContextDependencies::from_metadata(
                &obligation.request_payload,
            )?);
    if let Some(payload) = obligation
        .result_payload
        .as_ref()
        .filter(|payload| payload.is_object() || payload.is_null())
    {
        protection =
            protection.with_context_dependencies(&ContextDependencies::from_metadata(payload)?);
    }
    if protection.is_protected() || result_payload.is_object() || result_payload.is_null() {
        protection.protect_metadata(result_payload)?;
    }
    if let Some(authority) = protection.authority_for_write()? {
        authority.require_destination(run.bear_id, Some(run.user_id), None)?;
    }
    Ok(protection)
}

pub async fn record_and_settle_tool_result_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let attempt_token_hash = attempt_token_hash.to_owned();
        let obligation_kind = obligation_kind.to_owned();
        let obligation_id = obligation_id.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::record_and_settle_tool_result_on(
                        connection,
                        &run,
                        &obligation,
                        &attempt_token_hash,
                        &obligation_kind,
                        &obligation_id,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::record_and_settle_tool_result_on(
        &mut tx,
        run,
        obligation,
        attempt_token_hash,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn record_and_settle_tool_result_for_step_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let attempt_token_hash = attempt_token_hash.to_owned();
        let obligation_kind = obligation_kind.to_owned();
        let obligation_id = obligation_id.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::record_and_settle_tool_result_for_step_on(
                        connection,
                        &run,
                        &obligation,
                        result_turn_step_id,
                        &attempt_token_hash,
                        &obligation_kind,
                        &obligation_id,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::record_and_settle_tool_result_for_step_on(
        &mut tx,
        run,
        obligation,
        result_turn_step_id,
        attempt_token_hash,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn record_and_settle_workspace_hat_permission_result_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    permission_id: &str,
    mut result_payload: Value,
    grant: &turn_runs::WorkspacePermissionGrant,
    protection: &ConversationOutputProtection,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        authority.require_destination(
            grant.bear_id.as_uuid(),
            Some(grant.actor.get()),
            Some(grant.conversation_id),
        )?;
        let run = run.clone();
        let obligation = obligation.clone();
        let permission_id = permission_id.to_owned();
        let grant = grant.clone();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::record_and_settle_workspace_hat_permission_result_on(
                        connection,
                        &run,
                        &obligation,
                        &permission_id,
                        result_payload,
                        &grant,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::record_and_settle_workspace_hat_permission_result_on(
        &mut tx,
        run,
        obligation,
        permission_id,
        result_payload,
        grant,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn record_and_settle_permission_result_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let normalized_decision = normalized_decision.to_owned();
        let obligation_kind = obligation_kind.to_owned();
        let obligation_id = obligation_id.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::record_and_settle_permission_result_on(
                        connection,
                        &run,
                        &obligation,
                        &normalized_decision,
                        &obligation_kind,
                        &obligation_id,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::record_and_settle_permission_result_on(
        &mut tx,
        run,
        obligation,
        normalized_decision,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn record_and_settle_permission_result_for_step_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let normalized_decision = normalized_decision.to_owned();
        let obligation_kind = obligation_kind.to_owned();
        let obligation_id = obligation_id.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::record_and_settle_permission_result_for_step_on(
                        connection,
                        &run,
                        &obligation,
                        result_turn_step_id,
                        &normalized_decision,
                        &obligation_kind,
                        &obligation_id,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::record_and_settle_permission_result_for_step_on(
        &mut tx,
        run,
        obligation,
        result_turn_step_id,
        normalized_decision,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn settle_tool_result_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let attempt_token_hash = attempt_token_hash.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::settle_tool_result_on(
                        connection,
                        &run,
                        &obligation,
                        &attempt_token_hash,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::settle_tool_result_on(
        &mut tx,
        run,
        obligation,
        attempt_token_hash,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn settle_permission_result_with_output_protection(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    mut result_payload: Value,
    protection: &ConversationOutputProtection,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let protection = prepare_protection(run, obligation, &mut result_payload, protection)?;
    if let Some(authority) = protection.authority_for_write()? {
        let run = run.clone();
        let obligation = obligation.clone();
        let normalized_decision = normalized_decision.to_owned();
        return authority
            .with_pg(pool, move |connection| {
                Box::pin(async move {
                    let run = settlement::lock_run_on(connection, &run).await?;
                    settlement::settle_permission_result_on(
                        connection,
                        &run,
                        &obligation,
                        &normalized_decision,
                        result_payload,
                    )
                    .await
                })
            })
            .await;
    }
    let mut tx = pool.begin().await?;
    let run = &settlement::lock_run_on(&mut tx, run).await?;
    let outcome = settlement::settle_permission_result_on(
        &mut tx,
        run,
        obligation,
        normalized_decision,
        result_payload,
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}
