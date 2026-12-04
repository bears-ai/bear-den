use super::*;
use den_core::{
    context_dependencies::ContextDependencies,
    ids::{AgentLoopSessionKey, PersonalFactId},
};

#[tokio::test]
async fn dependency_observation_precedes_payload_without_resetting_tool_continuation() {
    let session = tests::test_session("output-session", Uuid::new_v4());
    let mut tracking = tests::test_tracking_stream_with_session(&session);
    tracking.pending_server_tool_continuation = Some("pending-call".into());
    tracking.inner = Box::pin(futures::stream::iter([
        Ok(RuntimeStreamEvent::ContextDependencies {
            session_key: AgentLoopSessionKey::new(session.session_key.as_str()),
            dependencies: ContextDependencies::default(),
        }),
        Ok(RuntimeStreamEvent::Semantic(
            RuntimeSemanticEvent::AssistantTextDelta {
                text: "ordinary output".into(),
            },
        )),
    ]));
    assert!(matches!(
        tracking.next().await,
        Some(Ok(RuntimeStreamEvent::ContextDependencies { .. }))
    ));
    assert_eq!(
        tracking.pending_server_tool_continuation.as_deref(),
        Some("pending-call")
    );
    assert!(tracking.assistant_text.is_empty());
    assert!(matches!(
        tracking.next().await,
        Some(Ok(RuntimeStreamEvent::Semantic(
            RuntimeSemanticEvent::AssistantTextDelta { .. }
        )))
    ));
}

#[tokio::test]
async fn protected_observation_without_authority_stops_before_payload() {
    let session = tests::test_session("missing-authority", Uuid::new_v4());
    let mut tracking = tests::test_tracking_stream_with_session(&session);
    tracking.inner = Box::pin(futures::stream::iter([
        Ok(RuntimeStreamEvent::ContextDependencies {
            session_key: AgentLoopSessionKey::new(session.session_key.as_str()),
            dependencies: ContextDependencies::personal_fact(
                session.bear_id.into(),
                PersonalFactId(Uuid::new_v4()),
            ),
        }),
        Ok(RuntimeStreamEvent::Semantic(
            RuntimeSemanticEvent::AssistantTextDelta {
                text: "must not escape".into(),
            },
        )),
    ]));
    assert!(matches!(
        tracking.next().await,
        Some(Err(DenError::Authorization(_)))
    ));
    assert!(tracking.assistant_text.is_empty());
    assert!(tracking.next().await.is_none());
    assert!(tracking.output_protection.authority_for_write().is_err());
}
