use super::{
    local_tool_request_payload, obligation_is_den_web_fetch, run_is_terminal, turn_obligations,
    turn_runs, turn_steps, validate_result_turn_step, DenError, ExistingClientResultOutcome,
    PermissionResultCoordinatorOutcome, ToolResultCoordinatorOutcome, Value,
};
use crate::turn_runs::settlement as obligation_sql;
use sqlx::PgConnection;

async fn existing_client_result_or_late_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: &Value,
) -> Result<Option<ExistingClientResultOutcome>, DenError> {
    if let Some(record) = turn_runs::existing_client_result_for_payload_on(
        connection,
        &run.run_id,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?
    {
        return Ok(Some(match record {
            turn_runs::TurnObligationResultRecord::DuplicateIdentical { row } => {
                ExistingClientResultOutcome::DuplicateIdentical {
                    result: row,
                    run_state: run.state.clone(),
                }
            }
            turn_runs::TurnObligationResultRecord::DuplicateConflict { existing_hash } => {
                ExistingClientResultOutcome::DuplicateConflict { existing_hash }
            }
            turn_runs::TurnObligationResultRecord::Inserted { .. } => unreachable!(),
        }));
    }
    if !run_is_terminal(run) && turn_obligations::obligation_is_open(obligation) {
        return Ok(None);
    }
    Ok(Some(ExistingClientResultOutcome::IgnoredLateResult {
        run_state: run.state.clone(),
        obligation_state: obligation.state.clone(),
    }))
}

async fn existing_tool_result_or_late_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: &Value,
) -> Result<Option<ToolResultCoordinatorOutcome>, DenError> {
    Ok(existing_client_result_or_late_on(
        connection,
        run,
        obligation,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?
    .map(|outcome| match outcome {
        ExistingClientResultOutcome::DuplicateIdentical { result, run_state } => {
            ToolResultCoordinatorOutcome::DuplicateIdentical { result, run_state }
        }
        ExistingClientResultOutcome::DuplicateConflict { existing_hash } => {
            ToolResultCoordinatorOutcome::DuplicateConflict { existing_hash }
        }
        ExistingClientResultOutcome::IgnoredLateResult {
            run_state,
            obligation_state,
        } => ToolResultCoordinatorOutcome::IgnoredLateResult {
            run_state,
            obligation_state,
        },
    }))
}

async fn existing_permission_result_or_late_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: &Value,
) -> Result<Option<PermissionResultCoordinatorOutcome>, DenError> {
    Ok(existing_client_result_or_late_on(
        connection,
        run,
        obligation,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await?
    .map(|outcome| match outcome {
        ExistingClientResultOutcome::DuplicateIdentical { result, run_state } => {
            PermissionResultCoordinatorOutcome::DuplicateIdentical { result, run_state }
        }
        ExistingClientResultOutcome::DuplicateConflict { existing_hash } => {
            PermissionResultCoordinatorOutcome::DuplicateConflict { existing_hash }
        }
        ExistingClientResultOutcome::IgnoredLateResult {
            run_state,
            obligation_state,
        } => PermissionResultCoordinatorOutcome::IgnoredLateResult {
            run_state,
            obligation_state,
        },
    }))
}

fn attach_tool_result(
    outcome: ToolResultCoordinatorOutcome,
    result: turn_runs::TurnObligationResultRow,
) -> ToolResultCoordinatorOutcome {
    match outcome {
        ToolResultCoordinatorOutcome::WaitingForMoreClientResults {
            run,
            open_obligations,
            ..
        } => ToolResultCoordinatorOutcome::WaitingForMoreClientResults {
            run,
            open_obligations,
            result: Some(result),
        },
        ToolResultCoordinatorOutcome::ContinueModel { run, .. } => {
            ToolResultCoordinatorOutcome::ContinueModel {
                run,
                result: Some(result),
            }
        }
        other => other,
    }
}

fn attach_permission_result(
    outcome: PermissionResultCoordinatorOutcome,
    result: turn_runs::TurnObligationResultRow,
) -> PermissionResultCoordinatorOutcome {
    match outcome {
        PermissionResultCoordinatorOutcome::DispatchLocalTool {
            run,
            tool_obligation,
            tool_call_id,
            tool_name,
            args,
            ..
        } => PermissionResultCoordinatorOutcome::DispatchLocalTool {
            run,
            tool_obligation,
            tool_call_id,
            tool_name,
            args,
            result: Some(result),
        },
        PermissionResultCoordinatorOutcome::ContinueModel { run, .. } => {
            PermissionResultCoordinatorOutcome::ContinueModel {
                run,
                result: Some(result),
            }
        }
        other => other,
    }
}

pub(super) async fn record_and_settle_tool_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    record_and_settle_tool_result_for_step_on(
        connection,
        run,
        obligation,
        obligation.turn_step_id,
        attempt_token_hash,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await
}

pub(super) async fn record_and_settle_tool_result_for_step_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    validate_result_turn_step(obligation, result_turn_step_id)?;
    if let Some(outcome) = existing_tool_result_or_late_on(
        connection,
        run,
        obligation,
        obligation_kind,
        obligation_id,
        &result_payload,
    )
    .await?
    {
        return Ok(outcome);
    }
    match turn_runs::record_claimed_tool_result_for_step_on(
        connection,
        run.run_id.as_str(),
        obligation.turn_step_id,
        obligation.id,
        obligation_id,
        attempt_token_hash,
        result_payload.clone(),
    )
    .await?
    {
        turn_runs::ClaimedToolResultRecord::ClaimRejected => {
            Ok(ToolResultCoordinatorOutcome::IgnoredLateResult {
                run_state: run.state.clone(),
                obligation_state: obligation.state.clone(),
            })
        }
        turn_runs::ClaimedToolResultRecord::Recorded(
            turn_runs::TurnObligationResultRecord::Inserted { row },
        ) => {
            let outcome = settle_recorded_tool_result_on(connection, run, obligation).await?;
            Ok(attach_tool_result(outcome, row))
        }
        turn_runs::ClaimedToolResultRecord::Recorded(
            turn_runs::TurnObligationResultRecord::DuplicateIdentical { row },
        ) => Ok(ToolResultCoordinatorOutcome::DuplicateIdentical {
            result: row,
            run_state: run.state.clone(),
        }),
        turn_runs::ClaimedToolResultRecord::Recorded(
            turn_runs::TurnObligationResultRecord::DuplicateConflict { existing_hash },
        ) => Ok(ToolResultCoordinatorOutcome::DuplicateConflict { existing_hash }),
    }
}

/// Claim a local-tool permission and its Den-owned workspace grant together.
/// Only an inserted result can create policy; duplicate identical replies may
/// complete an interrupted transition, but cannot insert another grant.
pub(super) async fn record_and_settle_workspace_hat_permission_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    permission_id: &str,
    result_payload: Value,
    grant: &turn_runs::WorkspacePermissionGrant,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let recorded = turn_runs::record_permission_result_with_workspace_grant_on(
        connection,
        &run.run_id,
        &run.session_id,
        obligation.id,
        permission_id,
        obligation.turn_step_id,
        result_payload.clone(),
        grant,
    )
    .await?;
    let row = match recorded {
        Some(
            turn_runs::TurnObligationResultRecord::Inserted { row }
            | turn_runs::TurnObligationResultRecord::DuplicateIdentical { row },
        ) => row,
        Some(turn_runs::TurnObligationResultRecord::DuplicateConflict { existing_hash }) => {
            return Ok(PermissionResultCoordinatorOutcome::DuplicateConflict { existing_hash });
        }
        None => {
            return Ok(PermissionResultCoordinatorOutcome::IgnoredLateResult {
                run_state: run.state.clone(),
                obligation_state: obligation.state.clone(),
            });
        }
    };
    let Some(tool_obligation) =
        obligation_sql::promote_workspace_grant_permission_to_tool_result_on(
            connection,
            obligation.id,
            result_payload,
        )
        .await?
    else {
        return Ok(PermissionResultCoordinatorOutcome::DuplicateIdentical {
            result: row,
            run_state: run.state.clone(),
        });
    };
    let tool_call_id = obligation.tool_call_id.clone().ok_or_else(|| {
        DenError::ValidationError("workspace-granted permission has no tool call".into())
    })?;
    let transitioned = turn_runs::transition_run_on(
        connection,
        &run.run_id,
        turn_runs::TurnRunState::WaitingForClient,
        None,
    )
    .await?;
    let payload = local_tool_request_payload(&obligation.request_payload)?;
    Ok(PermissionResultCoordinatorOutcome::DispatchLocalTool {
        run: transitioned,
        tool_obligation: Box::new(tool_obligation),
        tool_call_id,
        tool_name: payload.tool_name,
        args: payload.arguments,
        result: Some(row),
    })
}

pub(super) async fn record_and_settle_permission_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    record_and_settle_permission_result_for_step_on(
        connection,
        run,
        obligation,
        obligation.turn_step_id,
        normalized_decision,
        obligation_kind,
        obligation_id,
        result_payload,
    )
    .await
}

pub(super) async fn record_and_settle_permission_result_for_step_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    validate_result_turn_step(obligation, result_turn_step_id)?;
    if let Some(outcome) = existing_permission_result_or_late_on(
        connection,
        run,
        obligation,
        obligation_kind,
        obligation_id,
        &result_payload,
    )
    .await?
    {
        return Ok(outcome);
    }
    match turn_runs::record_client_result_for_step_on(
        connection,
        run.run_id.as_str(),
        obligation.turn_step_id,
        obligation_kind,
        obligation_id,
        result_payload.clone(),
    )
    .await?
    {
        turn_runs::TurnObligationResultRecord::Inserted { row } => {
            let outcome = settle_permission_result_on(
                connection,
                run,
                obligation,
                normalized_decision,
                result_payload,
            )
            .await?;
            Ok(attach_permission_result(outcome, row))
        }
        turn_runs::TurnObligationResultRecord::DuplicateIdentical { row } => {
            Ok(PermissionResultCoordinatorOutcome::DuplicateIdentical {
                result: row,
                run_state: run.state.clone(),
            })
        }
        turn_runs::TurnObligationResultRecord::DuplicateConflict { existing_hash } => {
            Ok(PermissionResultCoordinatorOutcome::DuplicateConflict { existing_hash })
        }
    }
}

pub(super) async fn settle_tool_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    let Some(_received_obligation) = obligation_sql::mark_claimed_result_received_on(
        connection,
        obligation.id,
        attempt_token_hash,
        result_payload,
    )
    .await?
    else {
        return Ok(ToolResultCoordinatorOutcome::IgnoredLateResult {
            run_state: run.state.clone(),
            obligation_state: obligation.state.clone(),
        });
    };

    settle_recorded_tool_result_on(connection, run, obligation).await
}

async fn settle_recorded_tool_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    let open_obligations = if let Some(step_id) = obligation.turn_step_id {
        obligation_sql::open_client_obligations_for_step_on(connection, step_id).await?
    } else {
        obligation_sql::open_client_obligations_for_run_on(connection, &run.run_id).await?
    };
    if !open_obligations.is_empty() {
        let transitioned = turn_runs::transition_run_on(
            connection,
            &run.run_id,
            turn_runs::TurnRunState::WaitingForClient,
            None,
        )
        .await?;
        return Ok(ToolResultCoordinatorOutcome::WaitingForMoreClientResults {
            run: transitioned,
            open_obligations,
            result: None,
        });
    }

    let transitioned = continue_after_client_result_on(connection, run, obligation).await?;
    Ok(ToolResultCoordinatorOutcome::ContinueModel {
        run: transitioned,
        result: None,
    })
}

pub(super) async fn settle_permission_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let Some(_received_obligation) =
        obligation_sql::mark_result_received_on(connection, obligation.id, result_payload).await?
    else {
        return Ok(PermissionResultCoordinatorOutcome::IgnoredLateResult {
            run_state: run.state.clone(),
            obligation_state: obligation.state.clone(),
        });
    };

    if normalized_decision == "granted" && !obligation_is_den_web_fetch(&obligation.request_payload)
    {
        return dispatch_local_tool_after_grant_on(connection, run, obligation).await;
    }

    let transitioned = continue_after_client_result_on(connection, run, obligation).await?;
    Ok(PermissionResultCoordinatorOutcome::ContinueModel {
        run: transitioned,
        result: None,
    })
}

async fn continue_after_client_result_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
) -> Result<Option<turn_runs::TurnRunRow>, DenError> {
    let _ = obligation_sql::mark_continued_on(connection, obligation.id).await?;
    if let Some(step_id) = obligation.turn_step_id {
        let _ = obligation_sql::transition_step_on(
            connection,
            step_id,
            turn_steps::TurnStepState::Continued,
        )
        .await?;
    }

    // A client result can race another result that completes the same step.
    // Only the caller that atomically claims this transition may start a model
    // continuation; a lost claim is an idempotent acknowledgement.
    turn_runs::claim_run_continuation_on(connection, &run.run_id, None).await
}

async fn dispatch_local_tool_after_grant_on(
    connection: &mut PgConnection,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    let Some(tool_call_id) = obligation.tool_call_id.clone() else {
        return Err(DenError::ValidationError(
            "granted armature-local permission obligation missing tool_call_id".to_string(),
        ));
    };
    let Some(tool_obligation) =
        obligation_sql::mark_waiting_for_tool_result_on(connection, obligation.id).await?
    else {
        return Ok(PermissionResultCoordinatorOutcome::IgnoredLateResult {
            run_state: run.state.clone(),
            obligation_state: obligation.state.clone(),
        });
    };
    let transitioned = turn_runs::transition_run_on(
        connection,
        &run.run_id,
        turn_runs::TurnRunState::WaitingForClient,
        None,
    )
    .await?;
    let payload = local_tool_request_payload(&obligation.request_payload)?;
    Ok(PermissionResultCoordinatorOutcome::DispatchLocalTool {
        run: transitioned,
        tool_obligation: Box::new(tool_obligation),
        tool_call_id,
        tool_name: payload.tool_name,
        args: payload.arguments,
        result: None,
    })
}

// Serialize sibling results before checking the remaining open obligations. Without
// this lock two uncommitted results can both see the other wait and never continue.
pub(super) async fn lock_run_on(
    connection: &mut PgConnection,
    expected: &turn_runs::TurnRunRow,
) -> Result<turn_runs::TurnRunRow, DenError> {
    let run_id = expected.run_id.as_str();
    let run = sqlx::query_as!(
        turn_runs::TurnRunRow,
        r#"
        SELECT id, run_id, session_id, bear_id, user_id, state,
               terminal_reason AS "terminal_reason?", created_at, updated_at,
               completed_at AS "completed_at?"
        FROM turn_runs
        WHERE run_id = $1
        FOR UPDATE
        "#,
        run_id,
    )
    .fetch_optional(&mut *connection)
    .await?
    .ok_or_else(|| DenError::NotFound("client result run not found".into()))?;
    if run.session_id != expected.session_id
        || run.bear_id != expected.bear_id
        || run.user_id != expected.user_id
    {
        return Err(DenError::Authorization(
            "Client result destination changed.".into(),
        ));
    }
    Ok(run)
}
