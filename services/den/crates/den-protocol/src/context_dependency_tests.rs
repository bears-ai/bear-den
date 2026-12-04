use super::*;
use den_core::{
    context_dependencies::ContextDependencies,
    ids::{AgentLoopSessionKey, BearId, PersonalFactId},
};
use uuid::Uuid;

#[test]
fn dependency_observations_cannot_cross_the_serde_boundary() {
    let event = RuntimeStreamEvent::ContextDependencies {
        session_key: AgentLoopSessionKey::new("private-session-key-canary"),
        dependencies: ContextDependencies::personal_fact(
            BearId::new(Uuid::from_u128(1)),
            PersonalFactId(Uuid::from_u128(2)),
        ),
    };
    assert!(serde_json::to_value(&event).is_err());
    let wire = serde_json::json!({"ContextDependencies": {"session_key": "forged", "dependencies": {"version": 1, "personal_facts": []}}});
    assert!(serde_json::from_value::<RuntimeStreamEvent>(wire).is_err());
    let debug = format!("{event:?}");
    assert!(!debug.contains("private-session-key-canary"));
    assert!(!debug.contains(&Uuid::from_u128(2).to_string()));
}

#[test]
fn ordinary_semantic_events_keep_their_existing_wire_shape() {
    let event = RuntimeStreamEvent::Semantic(RuntimeSemanticEvent::AssistantTextDelta {
        text: "ordinary output".into(),
    });
    let encoded = serde_json::to_value(&event).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({"Semantic": {"AssistantTextDelta": {"text": "ordinary output"}}})
    );
    assert_eq!(
        serde_json::from_value::<RuntimeStreamEvent>(encoded).unwrap(),
        event
    );
}
