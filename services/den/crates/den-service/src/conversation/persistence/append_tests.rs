use super::*;
use crate::conversation::message_types::ConversationMessageWrite;
use den_core::ids::{BearId, PersonalFactId};
use serde_json::json;

fn write() -> ConversationMessageWrite {
    ConversationMessageWrite::assistant_turn("canonical body", json!({"request_id":"request"}))
}

fn existing(write: &ConversationMessageWrite) -> ExistingMessage {
    ExistingMessage {
        id: Uuid::from_u128(9),
        sequence_no: 7,
        message_type: write.message_type.as_str().into(),
        role: write.role.map(|role| role.as_str().into()),
        visibility: write.visibility.as_str().into(),
        content_text: write.content_text.clone(),
        content_json: write.content_json.clone(),
        provider_message_id: write.provider_message_id.clone(),
    }
}

fn dependencies(id: u128) -> ContextDependencies {
    ContextDependencies::personal_fact(
        BearId::new(Uuid::from_u128(1)),
        PersonalFactId(Uuid::from_u128(id)),
    )
}

#[test]
fn ordinary_dedup_keeps_the_existing_identity_and_sequence() {
    let original = write();
    let mut retry = original.clone();
    retry.content_text = "legacy retry".into();
    let result = existing_message(existing(&original), &retry).unwrap();
    assert_eq!(result.id, Uuid::from_u128(9));
    assert_eq!(result.sequence_no, 7);
}

#[test]
fn protected_dedup_accepts_only_the_same_body_and_known_dependencies() {
    let mut original = write();
    dependencies(2)
        .attach_to_metadata(&mut original.content_json)
        .unwrap();
    assert!(existing_message(existing(&original), &original).is_ok());
    let mut changed = original.clone();
    changed.content_text = "different body".into();
    assert!(existing_message(existing(&original), &changed).is_err());
    assert!(existing_message(existing(&original), &write()).is_err());
    assert!(existing_message(existing(&write()), &original).is_err());
    let mut foreign = original.clone();
    dependencies(3)
        .attach_to_metadata(&mut foreign.content_json)
        .unwrap();
    assert!(existing_message(existing(&original), &foreign).is_err());
    let mut malformed = original.clone();
    malformed.content_json["den_context_dependencies"] = serde_json::Value::Null;
    assert!(existing_message(existing(&malformed), &original).is_err());
}
