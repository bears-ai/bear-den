use super::*;
use crate::agent_loop::source_admission::tests::{bind_client, fixture, test_session};
use den_core::ids::PersonalFactId;
use den_service::{
    bears::{db, hats, managed_blocks},
    personal_memory::{self as personal, OwnerMemoryAction, PreferredName},
};
use serde_json::{json, Value};

#[path = "provider_mock.rs"]
mod provider_mock;
use provider_mock::ProviderMock;

#[path = "public_start_tests.rs"]
mod public_start_tests;
#[path = "reconnection_tests.rs"]
mod reconnection_tests;
#[path = "replay_tests.rs"]
mod replay_tests;

struct TestRuntime {
    config: Config,
    stores: MemoryStoreManager,
    runs: std::sync::Mutex<Vec<(String, String)>>,
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        if let Ok(runs) = self.runs.lock() {
            for (client, run) in runs.iter() {
                remove_native_client_run(client, run);
            }
        }
        let _ = std::fs::remove_dir_all(&self.config.bear_sqlite_data_dir);
    }
}

impl TestRuntime {
    async fn new(pool: &PgPool, source: &AgentLoopSession, provider: &ProviderMock) -> Self {
        let mut config = Config::test_stub();
        config.personal_memory_recall_enabled = true;
        config.default_llm_model = "openai/gpt-4.1".into();
        config.llm_api_url.clone_from(&provider.url);
        config.den_secret_encryption_key = "runtime-recall-test-key".into();
        config.bear_sqlite_data_dir = std::env::temp_dir()
            .join(format!("runtime-recall-{}", Uuid::new_v4()))
            .to_string_lossy()
            .into_owned();
        configure_bear(pool, source.bear_id, &config).await;
        let stores = MemoryStoreManager::new(&config);
        Self {
            config,
            stores,
            runs: std::sync::Mutex::new(Vec::new()),
        }
    }

    async fn build(&self, pool: &PgPool, source: &AgentLoopSession) -> AgentLoopSession {
        self.try_build(pool, source).await.unwrap()
    }

    async fn try_build(
        &self,
        pool: &PgPool,
        source: &AgentLoopSession,
    ) -> Result<AgentLoopSession, DenError> {
        let deps = NativeRuntimeDeps {
            pool,
            config: &self.config,
            stores: &self.stores,
        };
        let session = build_session(
            &deps,
            BuildSessionInput {
                origin: source.origin,
                bear_id: source.bear_id,
                conversation_id: &source.conversation_id,
                client_session_id: &source.client_session_id,
                human_message: Some("Hello, what can we work on?"),
                runtime_context: None,
                session_id: Some(&source.client_session_id),
                workspace_roots: None,
                runtime_target: None,
                conversation_selection: None,
                user_id: source.user_id,
                client_context: None,
                client_tools: None,
                request_id: Some(Uuid::new_v4()),
                run_id: Some(&Uuid::new_v4().to_string()),
                checkpoint_audit_context: None,
                work_run_id: None,
                stream_tokens: true,
                technical_budget_recovery_start_payload: None,
                tool_messages: vec![],
            },
        )
        .await?;
        if let Some(run) = session.run_id.as_deref() {
            self.track_run(&session.client_session_id, run);
        }
        Ok(session)
    }

    fn track_run(&self, client: &str, run: &str) {
        self.runs
            .lock()
            .unwrap()
            .push((client.to_owned(), run.to_owned()));
    }

    fn overflow(&self, pool: &PgPool, session: &AgentLoopSession) -> AgentStepOverflowContext {
        SESSION_STORE.insert(session.clone());
        AgentStepOverflowContext {
            pool: pool.clone(),
            config: Arc::new(self.config.clone()),
            profile: session.profile,
            session_store: SESSION_STORE.clone(),
        }
    }

    async fn stream(&self, pool: &PgPool, session: &AgentLoopSession) -> RuntimeEventStream {
        run_agent_step_stream(
            &LlmClient::new(&self.config),
            session,
            Some(self.overflow(pool, session)),
        )
        .await
        .unwrap()
    }

    async fn send(&self, pool: &PgPool, session: &AgentLoopSession) {
        let mut stream = self.stream(pool, session).await;
        match stream.next().await.unwrap().unwrap() {
            RuntimeStreamEvent::ContextDependencies {
                session_key,
                dependencies,
            } => {
                assert_eq!(session_key.as_str(), session.session_key);
                assert_eq!(dependencies, session.context_dependencies);
            }
            _ => panic!("dependencies must precede all provider payloads"),
        }
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
    }

    async fn publish(
        &self,
        pool: &PgPool,
        source: &AgentLoopSession,
        value: &str,
        expected: Option<PersonalFactId>,
    ) -> PersonalFactId {
        let user = source.user_id.unwrap().into();
        personal::set_capture_enabled(pool, &self.stores, source.bear_id.into(), user, true)
            .await
            .unwrap();
        let candidate = personal::stage_owner_preferred_name(
            pool,
            &self.stores,
            source.bear_id.into(),
            user,
            Uuid::new_v4(),
            PreferredName::new(value).unwrap(),
        )
        .await
        .unwrap();
        personal::publish_preferred_name(
            pool,
            &self.stores,
            source.bear_id.into(),
            user,
            candidate.id(),
            expected,
        )
        .await
        .unwrap()
        .fact_id
    }
}

async fn configure_bear(pool: &PgPool, bear_id: Uuid, config: &Config) {
    db::set_bear_bifrost_virtual_key(
        pool,
        bear_id,
        Some("vk-recall-test"),
        Some("recall-test"),
        Some("sk-bf-recall-test"),
        &config.den_secret_encryption_key,
    )
    .await
    .unwrap();
    let bear = db::get_bear(pool, bear_id).await.unwrap().unwrap();
    managed_blocks::compile_and_store_managed_config_for_bear(pool, &bear)
        .await
        .unwrap();
}

async fn another_source(pool: &PgPool, bear_id: Uuid, user_id: i32) -> AgentLoopSession {
    db::grant_membership(pool, user_id, bear_id, Some(db::BEAR_ROLE_MEMBER))
        .await
        .unwrap();
    let source = test_session(
        bear_id,
        user_id,
        &format!("den-conv-{}", Uuid::new_v4()),
        &format!("recall-client-{}", Uuid::new_v4()),
        "recall-source",
    );
    let conversation = conversation_persistence::ensure_conversation_for_external_id(
        pool,
        bear_id,
        Some(user_id),
        &source.conversation_id,
        None,
        None,
    )
    .await
    .unwrap();
    let hat = hats::create_hat(
        pool,
        bear_id.into(),
        user_id.into(),
        &format!("Recall {}", Uuid::new_v4()),
        "A different conversational hat",
    )
    .await
    .unwrap();
    hats::bindings::bind_conversation_hat(pool, bear_id.into(), conversation.id, hat.id)
        .await
        .unwrap();
    bind_client(pool, &source, &source.conversation_id).await;
    source
}

fn assert_no_cached_name(session: &AgentLoopSession, value: &str) {
    assert!(!serde_json::to_string(&session.messages)
        .unwrap()
        .contains(value));
    assert!(!format!("{session:?}").contains(value));
    assert!(!session
        .session_info_runtime_snapshot()
        .to_string()
        .contains(value));
    assert!(!session
        .latest_projected_memory
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default()
        .contains(value));
    assert!(!session
        .latest_recalled_memory
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default()
        .contains(value));
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_recall_crosses_hats_not_people_or_bears_and_never_caches_the_fragment(
    pool: PgPool,
) {
    const ALICE: &str = "RuntimeAliceSentinel-7F2C";
    const BOB: &str = "RuntimeBobSentinel-49AD";
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    runtime.publish(&pool, &source, ALICE, None).await;
    let alice_source = another_source(&pool, source.bear_id, source.user_id.unwrap()).await;
    let alice = runtime.build(&pool, &alice_source).await;
    assert_no_cached_name(&alice, ALICE);
    assert!(!alice.context_dependencies.is_empty());
    let tools = serde_json::to_value(&alice.tools).unwrap();
    runtime.send(&pool, &alice).await;
    runtime.send(&pool, &alice).await;
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    for body in &bodies {
        assert_eq!(body.to_string().matches(ALICE).count(), 1);
        assert!(!body.to_string().contains(BOB));
        assert!(body.get("send_policy").is_none());
        assert_eq!(body["tools"].as_array().unwrap().len(), alice.tools.len());
    }
    assert_eq!(serde_json::to_value(&alice.tools).unwrap(), tools);
    assert_no_cached_name(&SESSION_STORE.get(&alice.session_key).unwrap(), ALICE);
    let key = AgentLoopSessionKey::new(alice.session_key.clone());
    let memory_authority = personal_memory_authority_for_session(
        &key,
        alice.bear_id,
        alice.user_id.unwrap(),
        alice.origin,
    )
    .unwrap()
    .unwrap();
    assert_eq!(memory_authority.dependencies(), &alice.context_dependencies);
    assert!(personal_memory_authority_for_session(
        &key,
        Uuid::new_v4(),
        alice.user_id.unwrap(),
        alice.origin
    )
    .is_err());
    assert!(personal_memory_authority_for_session(
        &key,
        alice.bear_id,
        alice.user_id.unwrap() + 1,
        alice.origin
    )
    .is_err());
    assert!(personal_memory_authority_for_session(
        &key,
        alice.bear_id,
        alice.user_id.unwrap(),
        den_core::TurnExecutionOrigin::InternalCuration
    )
    .is_err());
    assert!(
        personal_output_authority_for_session(&key, alice.bear_id, alice.user_id.unwrap())
            .is_some()
    );
    assert!(
        personal_output_authority_for_session(&key, Uuid::new_v4(), alice.user_id.unwrap())
            .is_none()
    );
    assert!(
        personal_output_authority_for_session(&key, alice.bear_id, alice.user_id.unwrap() + 1)
            .is_none()
    );
    assert!(personal_output_authority_for_session(
        &AgentLoopSessionKey::new("missing"),
        alice.bear_id,
        alice.user_id.unwrap()
    )
    .is_none());

    let bob_user = den_http::user::db::create_user(
        &pool,
        "recall-bob@example.test",
        "recallbob",
        "Bob",
        "unused",
    )
    .await
    .unwrap();
    let bob_source = another_source(&pool, source.bear_id, bob_user).await;
    let no_name = runtime.build(&pool, &bob_source).await;
    assert!(no_name.context_dependencies.is_empty());
    assert!(
        no_name.personal_recall.is_some(),
        "retain even an empty head snapshot"
    );
    assert!(no_name
        .personal_recall
        .as_ref()
        .unwrap()
        .output_authority()
        .is_none());
    runtime.send(&pool, &no_name).await;
    assert!(!provider.bodies()[2].to_string().contains(ALICE));
    runtime.publish(&pool, &bob_source, BOB, None).await;
    let bob = runtime.build(&pool, &bob_source).await;
    runtime.send(&pool, &bob).await;
    assert!(provider.bodies()[3].to_string().contains(BOB));
    assert!(!provider.bodies()[3].to_string().contains(ALICE));

    let bear = db::create_bear(
        &pool,
        db::BearParams {
            slug: "recall-other-bear",
            name: "Other Bear",
            description: "",
            system_prompt: "",
            default_model: None,
            tools_enabled: None,
            context_profile: None,
        },
    )
    .await
    .unwrap();
    let other_source = another_source(&pool, bear, source.user_id.unwrap()).await;
    configure_bear(&pool, bear, &runtime.config).await;
    let other = runtime.build(&pool, &other_source).await;
    runtime.send(&pool, &other).await;
    assert!(!provider.bodies()[4].to_string().contains(ALICE));
    assert!(!provider.bodies()[4].to_string().contains(BOB));
    for session in [alice, no_name, bob, other] {
        SESSION_STORE.remove(&session.session_key);
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_recall_budget_counts_ephemeral_fragment_and_keeps_tools_stable(
    pool: PgPool,
) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    runtime
        .publish(&pool, &source, "BudgetNameSentinel", None)
        .await;
    let session = runtime.build(&pool, &source).await;
    let before = serde_json::to_value(&session.messages).unwrap();
    let stream = runtime.stream(&pool, &session).await;
    let stored = SESSION_STORE.get(&session.session_key).unwrap();
    let budget = stored.latest_context_budget.unwrap();
    let rendered = session
        .personal_recall
        .as_ref()
        .unwrap()
        .render()
        .await
        .unwrap()
        .unwrap();
    let mut baseline = den_llm::ChatCompletionRequest {
        model: session.model.clone(),
        messages: session.messages.clone(),
        tools: session.tools.clone(),
        stream: true,
        tool_choice: None,
        temperature: None,
        max_tokens: None,
        thinking_effort: session.model_request_profile.thinking_effort,
        telemetry: Some(session.llm_telemetry()),
        send_policy: Default::default(),
    };
    let estimate = |request: &den_llm::ChatCompletionRequest| {
        crate::context_budget::estimate_context_budget(
            request,
            &session.budget_components,
            session.model_context_window,
            session.model_max_output_tokens,
            session.model_token_calibration,
        )
    };
    let without_name = estimate(&baseline);
    baseline.messages.insert(
        0,
        ChatMessage {
            role: "system".into(),
            content: Some(rendered.as_str().to_owned()),
            tool_call_id: None,
            name: None,
            tool_calls: None,
        },
    );
    assert_eq!(
        budget.estimated_input_tokens,
        estimate(&baseline).estimated_input_tokens
    );
    assert!(
        budget.estimated_input_tokens > without_name.estimated_input_tokens,
        "private text must count in the actual serialized request, not just its breakdown"
    );
    assert!(budget
        .components
        .iter()
        .any(|part| part.key == "personal_context"
            && part.estimated_characters == rendered.char_count() as u32));
    assert!(budget
        .components
        .iter()
        .any(|part| part.key == "personal_context" && part.estimated_characters > 0));
    assert_eq!(serde_json::to_value(&stored.messages).unwrap(), before);
    assert_eq!(
        serde_json::to_value(&stored.tools).unwrap(),
        serde_json::to_value(&session.tools).unwrap()
    );
    assert!(
        provider.bodies().is_empty(),
        "preflight does not send lazy provider requests"
    );
    drop(stream);
    let mut oversized = session.clone();
    oversized.messages.last_mut().unwrap().content = Some("x".repeat(4_300_000));
    let mut overflow = runtime.overflow(&pool, &oversized);
    let mut active_config = runtime.config.clone();
    active_config.compaction_mode = "active".into();
    overflow.config = Arc::new(active_config);
    assert!(
        matches!(
            run_agent_step_stream(&LlmClient::new(&runtime.config), &oversized, Some(overflow))
                .await,
            Err(DenError::ValidationError(_))
        ),
        "private overflow must use normal budget failure, not a generic summary"
    );
    assert!(provider.bodies().is_empty());
    SESSION_STORE.remove(&session.session_key);
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_personal_recall_rejects_corrected_retracted_erased_and_empty_stale_refs_before_lazy_http(
    pool: PgPool,
) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    let empty = runtime.build(&pool, &source).await;
    let mut lazy_empty = runtime.stream(&pool, &empty).await;
    let mut head = runtime
        .publish(&pool, &source, "OldRuntimeName", None)
        .await;
    let mut denied = false;
    while let Some(event) = lazy_empty.next().await {
        if matches!(event, Err(DenError::Authorization(_))) {
            denied = true;
            break;
        }
    }
    assert!(
        denied,
        "empty retained snapshot must not silently prepare a new head"
    );
    assert!(provider.bodies().is_empty());
    SESSION_STORE.remove(&empty.session_key);
    for action in 0..3 {
        if action > 0 {
            head = runtime
                .publish(&pool, &source, "OldRuntimeName", Some(head))
                .await;
        }
        let old = runtime.build(&pool, &source).await;
        let mut lazy = runtime.stream(&pool, &old).await;
        match action {
            0 => {
                head = runtime
                    .publish(&pool, &source, "CorrectedRuntimeName", Some(head))
                    .await;
            }
            1 => {
                personal::retract_preferred_name(
                    &pool,
                    &runtime.stores,
                    source.bear_id.into(),
                    source.user_id.unwrap().into(),
                    head,
                )
                .await
                .unwrap();
            }
            _ => {
                let inspection = personal::inspect_personal_memory(
                    &pool,
                    &runtime.stores,
                    source.bear_id.into(),
                    source.user_id.unwrap().into(),
                )
                .await
                .unwrap();
                personal::apply_owner_memory_action(
                    &pool,
                    &runtime.stores,
                    source.bear_id.into(),
                    source.user_id.unwrap().into(),
                    &inspection.owner,
                    OwnerMemoryAction::ErasePreferredNames {
                        request_id: Uuid::new_v4(),
                    },
                )
                .await
                .unwrap();
            }
        }
        let mut denied = false;
        while let Some(event) = lazy.next().await {
            if matches!(event, Err(DenError::Authorization(_))) {
                denied = true;
                break;
            }
        }
        assert!(denied);
        assert!(
            provider.bodies().is_empty(),
            "stale prepared input must cause zero inference HTTP"
        );
        SESSION_STORE.remove(&old.session_key);
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn native_recall_kill_switch_keeps_ordinary_conversations_running_without_private_inference(
    pool: PgPool,
) {
    let (source, canonical, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let mut runtime = TestRuntime::new(&pool, &source, &provider).await;
    let fact = runtime
        .publish(&pool, &source, "KillSwitchNameSentinel", None)
        .await;
    let dependencies = ContextDependencies::personal_fact(source.bear_id.into(), fact);
    let mut metadata = json!({});
    dependencies.attach_to_metadata(&mut metadata).unwrap();
    conversation_persistence::append_message(
        &pool,
        canonical,
        &den_service::conversation::message_types::ConversationMessageWrite::assistant_turn(
            "Protected whole row",
            metadata,
        ),
    )
    .await
    .unwrap();
    runtime.config.personal_memory_recall_enabled = false;
    let session = runtime.build(&pool, &source).await;
    assert!(session.personal_recall.is_none());
    assert!(session.protected_history);
    assert!(session.context_dependencies.is_empty());
    assert!(!serde_json::to_string(&session.messages)
        .unwrap()
        .contains("Protected whole row"));
    runtime.send(&pool, &session).await;
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].to_string().contains("KillSwitchNameSentinel"));
    assert!(!bodies[0].to_string().contains("Protected whole row"));
    SESSION_STORE.remove(&session.session_key);
}
