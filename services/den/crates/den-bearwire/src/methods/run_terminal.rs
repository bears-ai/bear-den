//! Terminal bodies retain their real content behind the output fence. Revocation
//! may still close control-plane state, but never by retrying the original body unguarded.
use den_core::DenError;
use den_runtime::turn_runs::{self, FinishRunResult, TurnRunState};
use den_service::conversation::events::ConversationOutputProtection;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

fn requires_control_fallback(error: &DenError, protection: &ConversationOutputProtection) -> bool {
    protection.is_protected() && matches!(error, DenError::Authorization(_))
}

fn control_data(state: TurnRunState) -> Value {
    json!({
        "outcome": state.as_str(),
        "reason": "output_authorization_changed",
        "message": "Output authorization changed before the turn was finalized.",
    })
}

pub(super) async fn persist(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    state: TurnRunState,
    reason: &str,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    let result = persist_once(
        pool, session_id, run_id, bear_id, user_id, state, reason, data, protection,
    )
    .await;
    match result {
        Err(error) if requires_control_fallback(&error, protection) => {
            persist_once(
                pool,
                session_id,
                run_id,
                bear_id,
                user_id,
                state,
                "output_authorization_changed",
                control_data(state),
                &ConversationOutputProtection::default(),
            )
            .await
        }
        result => result,
    }
}

async fn persist_once(
    pool: &PgPool,
    session_id: &str,
    run_id: &str,
    bear_id: Uuid,
    user_id: i32,
    state: TurnRunState,
    reason: &str,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    match state {
        TurnRunState::Completed => {
            turn_runs::complete_run_with_output_protection(
                pool,
                session_id,
                run_id,
                bear_id,
                user_id,
                Some(reason),
                data,
                protection,
            )
            .await
        }
        TurnRunState::Failed => {
            turn_runs::fail_run_with_output_protection(
                pool, session_id, run_id, bear_id, user_id, reason, data, protection,
            )
            .await
        }
        TurnRunState::Cancelled => {
            turn_runs::cancel_run_with_output_protection(
                pool, session_id, run_id, bear_id, user_id, reason, data, protection,
            )
            .await
        }
        _ => Err(DenError::System(
            "Terminal persistence requires a terminal run state.".into(),
        )),
    }
}

#[cfg(test)]
#[path = "run_terminal_tests.rs"]
mod tests;
