use super::*;
use den_service::conversation::message_types::{
    ConversationMessageRole, ConversationMessageType, ConversationMessageVisibility,
    ConversationMessageWrite,
};

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_replay_admits_current_rows_then_omits_obsolete_whole_rows(pool: PgPool) {
    let (source, canonical, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    let fact = runtime
        .publish(&pool, &source, "ReplayNameSentinel", None)
        .await;
    let dependencies = ContextDependencies::personal_fact(source.bear_id.into(), fact);
    let mut metadata = json!({});
    dependencies.attach_to_metadata(&mut metadata).unwrap();
    conversation_persistence::append_message(
        &pool,
        canonical,
        &ConversationMessageWrite::assistant_turn("Protected derived response sentinel", metadata),
    )
    .await
    .unwrap();
    let current = runtime.build(&pool, &source).await;
    assert_eq!(current.context_dependencies, dependencies);
    assert!(current.protected_history);
    assert!(serde_json::to_string(&current.messages)
        .unwrap()
        .contains("Protected derived response sentinel"));
    runtime.send(&pool, &current).await;
    assert!(provider.bodies()[0]
        .to_string()
        .contains("Protected derived response sentinel"));
    personal::retract_preferred_name(
        &pool,
        &runtime.stores,
        source.bear_id.into(),
        source.user_id.unwrap().into(),
        fact,
    )
    .await
    .unwrap();
    let fresh = runtime.build(&pool, &source).await;
    assert!(fresh.protected_history);
    assert!(fresh.context_dependencies.is_empty());
    assert!(fresh
        .personal_recall
        .as_ref()
        .unwrap()
        .output_authority()
        .is_none());
    assert!(!serde_json::to_string(&fresh.messages)
        .unwrap()
        .contains("Protected derived response sentinel"));
    runtime.send(&pool, &fresh).await;
    let outgoing = provider.bodies()[1].to_string();
    assert!(!outgoing.contains("Protected derived response sentinel"));
    assert!(!outgoing.contains("ReplayNameSentinel"));
    SESSION_STORE.remove(&current.session_key);
    SESSION_STORE.remove(&fresh.session_key);
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_replay_denies_unknown_or_foreign_rows_even_when_hidden(pool: PgPool) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    runtime
        .publish(&pool, &source, "OwnerNameSentinel", None)
        .await;
    for bear in [source.bear_id, Uuid::new_v4()] {
        let source = another_source(&pool, source.bear_id, source.user_id.unwrap()).await;
        let canonical = conversation_persistence::get_conversation_for_external_id(
            &pool,
            source.bear_id,
            &source.conversation_id,
        )
        .await
        .unwrap()
        .unwrap()
        .id;
        let mut metadata = json!({});
        ContextDependencies::personal_fact(bear.into(), PersonalFactId(Uuid::new_v4()))
            .attach_to_metadata(&mut metadata)
            .unwrap();
        conversation_persistence::append_message(
            &pool,
            canonical,
            &ConversationMessageWrite::structured(
                ConversationMessageType::WorkflowEvent,
                Some(ConversationMessageRole::Assistant),
                ConversationMessageVisibility::DiagnosticOnly,
                "Never a visibility-based authorization bypass",
                metadata,
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            runtime.try_build(&pool, &source).await,
            Err(DenError::Authorization(_))
        ));
    }
    assert!(provider.bodies().is_empty());
}

#[sqlx::test(migrations = "../../migrations")]
async fn runtime_personal_reference_rejects_source_swaps_before_pool_access(pool: PgPool) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    runtime
        .publish(&pool, &source, "SourceNameSentinel", None)
        .await;
    let session = runtime.build(&pool, &source).await;
    let closed = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost:1/unused")
        .unwrap();
    closed.close().await;
    for swap in 0..5 {
        let mut wrong = session.clone();
        match swap {
            0 => wrong.bear_id = Uuid::new_v4(),
            1 => wrong.user_id = Some(wrong.user_id.unwrap() + 1),
            2 => wrong.conversation_id = "different-conversation".into(),
            3 => wrong.client_session_id = "different-client".into(),
            _ => wrong.origin = den_core::TurnExecutionOrigin::BrowserTaskSession,
        }
        assert!(matches!(
            require_ordinary_session_source(&closed, (&wrong).into()).await,
            Err(DenError::Authorization(_))
        ));
    }
    SESSION_STORE.remove(&session.session_key);
}
