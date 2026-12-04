use super::*;

fn artifact_read(metadata: serde_json::Value) -> ToolOutputArtifactRead {
    ToolOutputArtifactRead {
        id: Uuid::nil(),
        artifact_ref: "tool-output://test".into(),
        tool_call_id: "call".into(),
        tool_name: Some("read_file".into()),
        source: "test".into(),
        content: "artifact content".into(),
        offset: 0,
        limit_chars: 100,
        total_chars: 16,
        truncated: false,
        metadata,
    }
}

#[test]
fn artifact_read_projection_preserves_public_metadata_but_not_private_authority_fields() {
    let mut metadata = serde_json::json!({
        "public": "retained",
        "den_tool_output_owner": {"user_id": 9},
    });
    den_core::context_dependencies::ContextDependencies::default()
        .attach_to_metadata(&mut metadata)
        .unwrap();
    let projected = model_tool_output_read(
        artifact_read(metadata),
        &ConversationOutputProtection::default(),
    )
    .unwrap();
    assert_eq!(projected["content"], "artifact content");
    assert_eq!(
        projected["metadata"],
        serde_json::json!({"public":"retained"})
    );
}

#[test]
fn artifact_read_projection_rejects_dependencies_outside_the_request_snapshot() {
    let mut metadata = serde_json::json!({});
    den_core::context_dependencies::ContextDependencies::personal_fact(
        Uuid::new_v4().into(),
        den_core::ids::PersonalFactId(Uuid::new_v4()),
    )
    .attach_to_metadata(&mut metadata)
    .unwrap();
    assert!(matches!(
        model_tool_output_read(
            artifact_read(metadata),
            &ConversationOutputProtection::default()
        ),
        Err(DenError::Authorization(_))
    ));
}

#[test]
fn compacted_tool_output_read_requires_its_verified_descriptor_audience() {
    for origin in [
        TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
        TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Absent),
        TurnExecutionOrigin::BrowserTaskSession,
    ] {
        assert!(
            require_tool_output_read_origin(origin).is_ok(),
            "{origin:?}"
        );
    }
    for origin in [
        TurnExecutionOrigin::ChannelConversation,
        TurnExecutionOrigin::AuthorizedWorkRun(ArmatureAvailability::Absent),
        TurnExecutionOrigin::InternalCuration,
        TurnExecutionOrigin::InboundObservation,
    ] {
        assert!(
            matches!(
                require_tool_output_read_origin(origin),
                Err(DenError::Authorization(_))
            ),
            "{origin:?}"
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn compacted_tool_output_read_rechecks_actor_before_artifact_lookup(
    pool: sqlx::PgPool,
) -> Result<(), DenError> {
    let result = tool_output_read_result(
        &pool,
        Uuid::new_v4(),
        Some(1),
        "invented-conversation",
        "invented-session",
        TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
        serde_json::json!({ "artifact_ref": "tool-output://invented" }),
        &ConversationOutputProtection::default(),
    )
    .await;
    assert!(matches!(result, Err(DenError::Authorization(_))));
    Ok(())
}
