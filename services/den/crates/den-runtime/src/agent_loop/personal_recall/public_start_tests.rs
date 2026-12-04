use super::*;
use std::time::Duration;

async fn start(
    runtime: &TestRuntime,
    pool: &PgPool,
    source: &AgentLoopSession,
    run: &str,
) -> RuntimeEventStream {
    let canonical = conversation_persistence::get_conversation_for_external_id(
        pool,
        source.bear_id,
        &source.conversation_id,
    )
    .await
    .unwrap()
    .unwrap();
    let binding = RoleRuntimeBinding {
        binding_id: den_service::bears::hats::turn_binding::NativeTurnSource::Conversation(
            canonical.id,
        )
        .binding_id(source.bear_id.into()),
        compatibility_backend: Some("native".into()),
    };
    runtime.track_run(&source.client_session_id, run);
    start_native_client_turn_event_stream(TurnStartRequest {
        sqlx_pool: pool,
        config: &runtime.config,
        memory_stores: &runtime.stores,
        request_id: Uuid::new_v4(),
        run_id: Some(run),
        checkpoint_audit_context: None,
        user_id: source.user_id.unwrap(),
        session_id: &source.client_session_id,
        bear_id: source.bear_id,
        bear_slug: &source.bear_slug,
        client: "bear-armature",
        cwd: None,
        workspace_roots: None,
        binding: &binding,
        conversation_selection: &source.conversation_id,
        upstream_target: &source.conversation_id,
        prompt: "Continue our ordinary conversation",
        prompt_context: None,
        client_tools: None,
        runtime_context: None,
        runtime_context_len: 0,
        technical_budget_recovery_start_payload: None,
        stream_tokens: true,
        api_style: None,
        supports_reasoning_effort: None,
    })
    .await
    .unwrap()
}

async fn finish(
    mut stream: RuntimeEventStream,
    source: &AgentLoopSession,
    run: &str,
    expected: &ContextDependencies,
) -> String {
    let prefix = stream.next().await.unwrap().unwrap();
    match &prefix {
        RuntimeStreamEvent::ContextDependencies {
            session_key,
            dependencies,
        } => {
            assert_eq!(
                session_key.as_str(),
                agent_loop_session_key(&source.conversation_id, &source.client_session_id, run,)
            );
            assert_eq!(dependencies, expected);
        }
        _ => panic!("public native start must emit dependency authority before payload"),
    }
    assert!(
        serde_json::to_value(&prefix).is_err(),
        "server-only authority cannot be serialized"
    );
    assert!(
        crate::runtime::bearwire_projection::wire::runtime_stream_event_to_bearwire_events(prefix)
            .is_empty()
    );
    let mut text = String::new();
    let mut wire = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = stream.next().await {
            let event = event.unwrap();
            if let RuntimeStreamEvent::Semantic(RuntimeSemanticEvent::AssistantTextDelta {
                text: delta,
            }) = &event
            {
                text.push_str(delta);
            }
            wire.extend(
                crate::runtime::bearwire_projection::wire::runtime_stream_event_to_bearwire_events(
                    event,
                ),
            );
        }
    })
    .await
    .expect("local native turn completes");
    let projected = serde_json::to_string(&wire).unwrap();
    assert!(!projected.contains("den_context_dependencies"));
    for (_, fact) in expected.personal_facts() {
        assert!(
            !projected.contains(&fact.0.to_string()),
            "private dependency locators must not reach BearWire"
        );
    }
    remove_native_client_run(&source.client_session_id, run);
    text
}

#[sqlx::test(migrations = "../../migrations")]
async fn public_native_start_persists_protected_output_replays_it_once_and_omits_it_after_retraction(
    pool: PgPool,
) {
    const NAME: &str = "PublicStartNameSentinel";
    const FIRST: &str = "Derived greeting PublicStartNameSentinel";
    const SECOND: &str = "Second protected response without a name";
    let (source, canonical, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    let fact = runtime.publish(&pool, &source, NAME, None).await;
    let dependencies = ContextDependencies::personal_fact(source.bear_id.into(), fact);
    provider.reply_text(FIRST);
    let first_run = Uuid::new_v4().to_string();
    let stream = start(&runtime, &pool, &source, &first_run).await;
    let key = agent_loop_session_key(
        &source.conversation_id,
        &source.client_session_id,
        &first_run,
    );
    let stored = SESSION_STORE.get(&key).unwrap();
    assert_no_cached_name(&stored, NAME);
    assert!(
        provider.bodies().is_empty(),
        "the public start wrapper must preserve lazy inference"
    );
    assert_eq!(
        finish(stream, &source, &first_run, &dependencies).await,
        FIRST
    );
    let rows = conversation_persistence::list_messages_page(&pool, canonical, None, 100)
        .await
        .unwrap();
    let output = rows
        .iter()
        .filter(|row| row.content_text == FIRST)
        .collect::<Vec<_>>();
    assert_eq!(
        output.len(),
        1,
        "public native completion must persist its assistant output exactly once"
    );
    assert_eq!(
        ContextDependencies::from_metadata(&output[0].content_json).unwrap(),
        dependencies
    );

    provider.reply_text(SECOND);
    let second_run = Uuid::new_v4().to_string();
    let stream = start(&runtime, &pool, &source, &second_run).await;
    assert_eq!(
        finish(stream, &source, &second_run, &dependencies).await,
        SECOND
    );
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        bodies[1].to_string().matches(FIRST).count(),
        1,
        "next request replays one canonical assistant row"
    );
    assert_eq!(bodies[0]["tools"], bodies[1]["tools"]);

    personal::retract_preferred_name(
        &pool,
        &runtime.stores,
        source.bear_id.into(),
        source.user_id.unwrap().into(),
        fact,
    )
    .await
    .unwrap();
    provider.reply_text("Ordinary response after retraction");
    let third_run = Uuid::new_v4().to_string();
    let stream = start(&runtime, &pool, &source, &third_run).await;
    let key = agent_loop_session_key(
        &source.conversation_id,
        &source.client_session_id,
        &third_run,
    );
    let stored = SESSION_STORE.get(&key).unwrap();
    assert!(
        stored.protected_history,
        "omission must still suppress generic compaction"
    );
    assert!(stored.context_dependencies.is_empty());
    assert_eq!(
        finish(stream, &source, &third_run, &ContextDependencies::default()).await,
        "Ordinary response after retraction"
    );
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 3);
    let fresh = bodies[2].to_string();
    for omitted in [NAME, FIRST, SECOND] {
        assert!(!fresh.contains(omitted));
    }
    assert_eq!(
        bodies[0]["tools"], bodies[2]["tools"],
        "personal recall must not hide ordinary tools"
    );
    // Retraction is replay omission, not erasure of the owner's retained historical evidence.
    let rows = conversation_persistence::list_messages_page(&pool, canonical, None, 100)
        .await
        .unwrap();
    assert!(rows.iter().any(|row| row.content_text == FIRST));
    assert!(rows.iter().any(|row| row.content_text == SECOND));
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_send_guard_rechecks_after_real_http_retry_and_releases_storage_before_io(
    pool: PgPool,
) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    let fact = runtime
        .publish(&pool, &source, "ActualRetryNameSentinel", None)
        .await;
    let session = runtime.build(&pool, &source).await;
    provider.hold_first_retry();
    let mut stream = runtime.stream(&pool, &session).await;
    let mut consumer = tokio::spawn(async move {
        while let Some(event) = stream.next().await {
            if let Err(error) = event {
                return error;
            }
        }
        panic!("revoked provider retry must fail authorization");
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while provider.bodies().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first inference HTTP reaches the local provider");
    assert!(provider.bodies()[0]
        .to_string()
        .contains("ActualRetryNameSentinel"));
    // The provider is holding the first HTTP response. Revocation must still finish now.
    tokio::time::timeout(
        Duration::from_secs(5),
        personal::retract_preferred_name(
            &pool,
            &runtime.stores,
            source.bear_id.into(),
            source.user_id.unwrap().into(),
            fact,
        ),
    )
    .await
    .expect("no personal storage lock may span provider HTTP")
    .unwrap();
    provider.release_retry();
    let error = match tokio::time::timeout(Duration::from_secs(10), &mut consumer).await {
        Ok(result) => result.unwrap(),
        Err(_) => {
            consumer.abort();
            panic!("revoked retry did not settle within the local test timeout");
        }
    };
    assert!(matches!(error, DenError::Authorization(_)));
    assert_eq!(
        provider.bodies().len(),
        1,
        "the retry must be denied before a second HTTP send"
    );
    SESSION_STORE.remove(&session.session_key);
}
