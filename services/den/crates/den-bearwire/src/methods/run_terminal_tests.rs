use super::*;
use den_core::{context_dependencies::ContextDependencies, ids::PersonalFactId};

fn protected() -> ConversationOutputProtection {
    ConversationOutputProtection::new(
        ContextDependencies::personal_fact(
            Uuid::from_u128(1).into(),
            PersonalFactId(Uuid::from_u128(2)),
        ),
        None,
    )
}

#[test]
fn only_protected_authorization_denial_allows_a_control_only_terminal_retry() {
    assert!(requires_control_fallback(
        &DenError::Authorization("revoked".into()),
        &protected()
    ));
    assert!(!requires_control_fallback(
        &DenError::Authorization("wrong destination".into()),
        &ConversationOutputProtection::default()
    ));
    for error in [
        DenError::Database("unavailable".into()),
        DenError::System("join failed".into()),
        DenError::ValidationError("invalid data".into()),
    ] {
        assert!(!requires_control_fallback(&error, &protected()));
    }
}

#[test]
fn revocation_terminal_retains_only_typed_control_state() {
    for state in [
        TurnRunState::Completed,
        TurnRunState::Failed,
        TurnRunState::Cancelled,
    ] {
        assert_eq!(
            control_data(state),
            json!({
                "outcome":state.as_str(),
                "reason":"output_authorization_changed",
                "message":"Output authorization changed before the turn was finalized.",
            })
        );
    }
}
