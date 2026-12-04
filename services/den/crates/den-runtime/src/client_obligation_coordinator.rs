use den_core::context_dependencies::ContextDependencies;
use den_service::conversation::events::ConversationOutputProtection;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

#[cfg(test)]
mod output_tests;
mod protected;
pub use protected::*;
mod settlement;

use den_core::DenError;

use den_core::tools::constants::DEN_WEB_FETCH;

use crate::{turn_obligations, turn_runs, turn_steps};

#[derive(Debug, Deserialize)]
struct LocalToolRequestPayload {
    #[serde(default = "default_local_tool_name")]
    tool_name: String,
    #[serde(default)]
    arguments: Value,
}

fn default_local_tool_name() -> String {
    "local_tool".to_string()
}

fn local_tool_request_payload(value: &Value) -> Result<LocalToolRequestPayload, DenError> {
    serde_json::from_value(value.clone()).map_err(|err| {
        DenError::ValidationError(format!("invalid local tool request payload: {err}"))
    })
}

fn obligation_is_den_web_fetch(obligation_payload: &Value) -> bool {
    let tool_name = obligation_payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    den_core::tools::descriptor::builtin_den_tool_descriptor_for_provider_name(tool_name)
        .map(|descriptor| descriptor.name == DEN_WEB_FETCH)
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub enum ToolResultCoordinatorOutcome {
    WaitingForMoreClientResults {
        run: Option<turn_runs::TurnRunRow>,
        open_obligations: Vec<turn_obligations::TurnObligationRow>,
        result: Option<turn_runs::TurnObligationResultRow>,
    },
    ContinueModel {
        run: Option<turn_runs::TurnRunRow>,
        result: Option<turn_runs::TurnObligationResultRow>,
    },
    DuplicateIdentical {
        result: turn_runs::TurnObligationResultRow,
        run_state: String,
    },
    DuplicateConflict {
        existing_hash: String,
    },
    IgnoredLateResult {
        run_state: String,
        obligation_state: String,
    },
}

#[derive(Debug, Clone)]
pub enum PermissionResultCoordinatorOutcome {
    DispatchLocalTool {
        run: Option<turn_runs::TurnRunRow>,
        tool_obligation: Box<turn_obligations::TurnObligationRow>,
        tool_call_id: String,
        tool_name: String,
        args: Value,
        result: Option<turn_runs::TurnObligationResultRow>,
    },
    ContinueModel {
        run: Option<turn_runs::TurnRunRow>,
        result: Option<turn_runs::TurnObligationResultRow>,
    },
    DuplicateIdentical {
        result: turn_runs::TurnObligationResultRow,
        run_state: String,
    },
    DuplicateConflict {
        existing_hash: String,
    },
    IgnoredLateResult {
        run_state: String,
        obligation_state: String,
    },
}

fn validate_result_turn_step(
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
) -> Result<(), DenError> {
    if result_turn_step_id.is_some() && result_turn_step_id != obligation.turn_step_id {
        return Err(DenError::ValidationError(format!(
            "turn_step_id mismatch for obligation {}: expected {:?}, got {:?}",
            obligation.id, obligation.turn_step_id, result_turn_step_id
        )));
    }
    Ok(())
}

fn run_is_terminal(run: &turn_runs::TurnRunRow) -> bool {
    matches!(run.state.as_str(), "completed" | "failed" | "cancelled")
}

enum ExistingClientResultOutcome {
    DuplicateIdentical {
        result: turn_runs::TurnObligationResultRow,
        run_state: String,
    },
    DuplicateConflict {
        existing_hash: String,
    },
    IgnoredLateResult {
        run_state: String,
        obligation_state: String,
    },
}

pub async fn record_and_settle_tool_result(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    record_and_settle_tool_result_with_output_protection(
        pool,
        run,
        obligation,
        attempt_token_hash,
        obligation_kind,
        obligation_id,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn record_and_settle_tool_result_for_step(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    attempt_token_hash: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    record_and_settle_tool_result_for_step_with_output_protection(
        pool,
        run,
        obligation,
        result_turn_step_id,
        attempt_token_hash,
        obligation_kind,
        obligation_id,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn record_and_settle_workspace_hat_permission_result(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    permission_id: &str,
    result_payload: Value,
    grant: &turn_runs::WorkspacePermissionGrant,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    record_and_settle_workspace_hat_permission_result_with_output_protection(
        pool,
        run,
        obligation,
        permission_id,
        result_payload,
        grant,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn record_and_settle_permission_result(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    record_and_settle_permission_result_with_output_protection(
        pool,
        run,
        obligation,
        normalized_decision,
        obligation_kind,
        obligation_id,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn record_and_settle_permission_result_for_step(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    result_turn_step_id: Option<uuid::Uuid>,
    normalized_decision: &str,
    obligation_kind: &str,
    obligation_id: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    record_and_settle_permission_result_for_step_with_output_protection(
        pool,
        run,
        obligation,
        result_turn_step_id,
        normalized_decision,
        obligation_kind,
        obligation_id,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn settle_tool_result(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    attempt_token_hash: &str,
    result_payload: Value,
) -> Result<ToolResultCoordinatorOutcome, DenError> {
    settle_tool_result_with_output_protection(
        pool,
        run,
        obligation,
        attempt_token_hash,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}

pub async fn settle_permission_result(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    obligation: &turn_obligations::TurnObligationRow,
    normalized_decision: &str,
    result_payload: Value,
) -> Result<PermissionResultCoordinatorOutcome, DenError> {
    settle_permission_result_with_output_protection(
        pool,
        run,
        obligation,
        normalized_decision,
        result_payload,
        &ConversationOutputProtection::default(),
    )
    .await
}
