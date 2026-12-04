use super::*;
use den_core::{context_dependencies::ContextDependencies, ids::PersonalFactId};
use serde_json::json;

#[test]
fn initial_and_final_storage_json_keep_root_dependencies_out_of_client_events() {
    let dependencies = ContextDependencies::personal_fact(
        Uuid::from_u128(1).into(),
        PersonalFactId(Uuid::from_u128(2)),
    );
    let mut event = BearWireEvent::ephemeral("message.delta", json!({"delta":"protected output"}));
    let initial = stored_event_json(&event, &dependencies).unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(&initial).unwrap(),
        dependencies
    );
    assert!(initial["data"].get("den_context_dependencies").is_none());
    event.sequence = Some(7);
    event.event_id = Some("event".into());
    let final_json = stored_event_json(&event, &dependencies).unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(&final_json).unwrap(),
        dependencies
    );
    assert_eq!(final_json["sequence"], 7);
    assert!(serde_json::to_value(event)
        .unwrap()
        .get("den_context_dependencies")
        .is_none());
}

#[test]
fn ordinary_event_storage_retains_its_existing_wire_shape() {
    let event = BearWireEvent::ephemeral("message.delta", json!({"delta":"ordinary output"}));
    assert_eq!(
        stored_event_json(&event, &ContextDependencies::default()).unwrap(),
        serde_json::to_value(&event).unwrap()
    );
}
