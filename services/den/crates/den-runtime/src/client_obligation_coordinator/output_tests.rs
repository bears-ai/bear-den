//! Settlement and artifact contracts exercised only through existing fixtures/production APIs.
use super::*;
use crate::{
    agent_loop::source_admission::tests::fixture,
    tool_output_artifacts::{self, ToolOutputArtifactInput},
    turn_waits::{self, PersistToolCallWaitInput},
};
use den_core::{config::Config, ids::BearId, TurnExecutionOrigin};
use den_memory::MemoryStoreManager;
use den_service::{
    artifacts,
    bears::hats,
    conversation::persistence,
    personal_memory::{self, PersonalOutputAuthority},
};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

struct MemoryDirectory(PathBuf);
impl Drop for MemoryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn output_protection(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    bear: BearId,
    user: i32,
    conversation: Uuid,
) -> ConversationOutputProtection {
    let mode = personal_memory::PersonalContextMode::OwnerApprovedPreferredName;
    let source = personal_memory::PersonalContextSource {
        bear_id: bear,
        user_id: user.into(),
        conversation_id: conversation,
        origin: TurnExecutionOrigin::ChannelConversation,
    };
    let reference = personal_memory::prepare_personal_context(pool, stores, mode, source)
        .await
        .unwrap()
        .unwrap();
    let fact = personal_memory::current_preferred_name(pool, stores, bear, user.into())
        .await
        .unwrap()
        .unwrap();
    let dependencies = ContextDependencies::personal_fact(bear, fact.fact_id);
    ConversationOutputProtection::new(
        dependencies.clone(),
        Some(PersonalOutputAuthority::new(
            mode,
            source,
            reference,
            stores.clone(),
            dependencies,
        )),
    )
}

async fn wait(
    pool: &PgPool,
    run: &turn_runs::TurnRunRow,
    permission: Option<&str>,
    protection: &ConversationOutputProtection,
) -> turn_obligations::TurnObligationRow {
    turn_waits::persist_bearwire_tool_call_wait_with_output_protection(
        pool,
        PersistToolCallWaitInput {
            process_epoch_id: Uuid::new_v4(),
            session_id: &run.session_id,
            run_id: &run.run_id,
            bear_id: run.bear_id,
            user_id: run.user_id,
            request_id: Uuid::new_v4(),
            tool_call_id: "call-name",
            tool_name: "fs_read_text_file",
            title: None,
            kind: None,
            arguments: &json!({"path":"name.txt"}),
            approval_request_id: permission,
            approval_required: permission.is_some(),
            approval_reason: None,
            event_run_id: Some(&run.run_id),
        },
        protection,
    )
    .await
    .unwrap()
    .obligation
    .unwrap()
}

async fn claim(pool: &PgPool, obligation: &turn_obligations::TurnObligationRow) -> String {
    let token = turn_obligations::lease_attempt_token_hash(&Uuid::new_v4().to_string());
    turn_obligations::claim_tool_execution(
        pool,
        obligation.id,
        &obligation.run_id,
        &obligation.session_id,
        obligation.tool_call_id.as_deref().unwrap(),
        &token,
    )
    .await
    .unwrap()
    .unwrap();
    token
}

fn artifact_input(run: &turn_runs::TurnRunRow, conversation: Uuid) -> ToolOutputArtifactInput {
    ToolOutputArtifactInput {
        bear_id: run.bear_id,
        user_id: Some(run.user_id),
        session_id: run.session_id.clone(),
        conversation_id: Some(conversation.to_string()),
        run_id: Some(run.run_id.clone()),
        tool_call_id: "call-name".into(),
        tool_name: Some("fs_read_text_file".into()),
        source: "bearwire_client",
        content_text: Some("preferred-name settlement canary".into()),
        content_json: Some(json!({"content":"preferred-name settlement canary"})),
        metadata: json!({"test":true}),
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn ordinary_permission_tool_chain_and_dedup_keep_working(pool: PgPool) {
    let (source, conversation, _) = fixture(&pool).await;
    let run = turn_runs::create_run(
        &pool,
        "ordinary-settlement",
        &source.client_session_id,
        source.bear_id,
        source.user_id.unwrap(),
    )
    .await
    .unwrap();
    let protection = ConversationOutputProtection::default();
    let obligation = wait(&pool, &run, Some("permission-name"), &protection).await;
    let granted = record_and_settle_permission_result(
        &pool,
        &run,
        &obligation,
        "granted",
        "permission",
        "permission-name",
        json!({"decision":"granted"}),
    )
    .await
    .unwrap();
    let PermissionResultCoordinatorOutcome::DispatchLocalTool {
        tool_obligation, ..
    } = granted
    else {
        panic!("ordinary granted tool must dispatch")
    };
    let token = claim(&pool, &tool_obligation).await;
    let payload = json!({"status":"ok","content":"ordinary result"});
    assert!(matches!(
        record_and_settle_tool_result(
            &pool,
            &run,
            &tool_obligation,
            &token,
            "tool",
            "call-name",
            payload.clone(),
        )
        .await
        .unwrap(),
        ToolResultCoordinatorOutcome::ContinueModel { run: Some(_), .. }
    ));
    assert!(matches!(
        record_and_settle_tool_result(
            &pool,
            &run,
            &tool_obligation,
            &token,
            "tool",
            "call-name",
            payload,
        )
        .await
        .unwrap(),
        ToolResultCoordinatorOutcome::DuplicateIdentical { .. }
    ));
    let artifact = tool_output_artifacts::create_tool_output_artifact(
        &pool,
        artifact_input(&run, conversation),
    )
    .await
    .unwrap();
    let durable = artifact.durable_artifact_ref.unwrap();
    let read = tool_output_artifacts::read_tool_output_artifact(
        &pool,
        run.bear_id,
        &run.session_id,
        &durable,
        0,
        1000,
    )
    .await
    .unwrap();
    assert_eq!(read.content, "preferred-name settlement canary");
    assert_eq!(
        turn_runs::client_result_count_for_run_kind(&pool, &run.run_id, "tool")
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn concurrent_sibling_results_continue_exactly_once(pool: PgPool) {
    let (source, _, _) = fixture(&pool).await;
    let run = turn_runs::create_run(
        &pool,
        "concurrent-settlement",
        &source.client_session_id,
        source.bear_id,
        source.user_id.unwrap(),
    )
    .await
    .unwrap();
    let step = turn_steps::ensure_active_step(&pool, &run.run_id)
        .await
        .unwrap();
    let mut obligations = Vec::new();
    for id in ["first", "second"] {
        let obligation = turn_obligations::upsert_tool_result_obligation_for_step(
            &pool,
            &run.run_id,
            &run.session_id,
            Some(step.id),
            id,
            None,
            json!({"tool_name":"fs_read_text_file","arguments":{}}),
        )
        .await
        .unwrap();
        let token = claim(&pool, &obligation).await;
        obligations.push((obligation, token));
    }
    let settle = |index: usize| {
        let (obligation, token) = &obligations[index];
        record_and_settle_tool_result(
            &pool,
            &run,
            obligation,
            token,
            "tool",
            obligation.tool_call_id.as_deref().unwrap(),
            json!({"status":"ok"}),
        )
    };
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(settle(0), settle(1))
    })
    .await
    .expect("sibling settlement must not deadlock");
    let outcomes = [first.unwrap(), second.unwrap()];
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| matches!(
                outcome,
                ToolResultCoordinatorOutcome::ContinueModel { run: Some(_), .. }
            ))
            .count(),
        1
    );
    assert_eq!(
        turn_runs::client_result_count_for_run_kind(&pool, &run.run_id, "tool")
            .await
            .unwrap(),
        2
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn protected_chain_artifact_and_late_erasure_use_one_connection(pool: PgPool) {
    let (source, conversation, hat) = fixture(&pool).await;
    let directory =
        MemoryDirectory(std::env::temp_dir().join(format!("settlement-{}", Uuid::new_v4())));
    let mut config = Config::test_stub();
    config.bear_sqlite_data_dir = directory.0.to_string_lossy().into_owned();
    let stores = MemoryStoreManager::new(&config);
    let bear: BearId = source.bear_id.into();
    let user = source.user_id.unwrap();
    personal_memory::set_capture_enabled(&pool, &stores, bear, user.into(), true)
        .await
        .unwrap();
    let candidate = personal_memory::stage_owner_preferred_name(
        &pool,
        &stores,
        bear,
        user.into(),
        Uuid::new_v4(),
        personal_memory::PreferredName::new("Settlement Canary").unwrap(),
    )
    .await
    .unwrap();
    personal_memory::publish_preferred_name(
        &pool,
        &stores,
        bear,
        user.into(),
        candidate.id(),
        None,
    )
    .await
    .unwrap();
    let protection = output_protection(&pool, &stores, bear, user, conversation).await;
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let run = turn_runs::create_run(
        &single,
        "protected-settlement",
        &source.client_session_id,
        source.bear_id,
        user,
    )
    .await
    .unwrap();
    let obligation = wait(&single, &run, Some("permission-name"), &protection).await;
    assert_eq!(
        ContextDependencies::from_metadata(&obligation.request_payload).unwrap(),
        *protection.dependencies()
    );
    let granted = tokio::time::timeout(
        Duration::from_secs(5),
        record_and_settle_permission_result_with_output_protection(
            &single,
            &run,
            &obligation,
            "granted",
            "permission",
            "permission-name",
            json!({"decision":"granted"}),
            &protection,
        ),
    )
    .await
    .expect("permission settlement must not borrow a second connection")
    .unwrap();
    let PermissionResultCoordinatorOutcome::DispatchLocalTool {
        tool_obligation,
        result: Some(result),
        ..
    } = granted
    else {
        panic!("protected granted tool must dispatch")
    };
    assert_eq!(
        ContextDependencies::from_metadata(&tool_obligation.request_payload).unwrap(),
        *protection.dependencies()
    );
    assert_eq!(
        ContextDependencies::from_metadata(&result.payload_json).unwrap(),
        *protection.dependencies()
    );
    let token = claim(&single, &tool_obligation).await;
    let payload = json!({"status":"ok","content":"protected result"});
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        record_and_settle_tool_result_with_output_protection(
            &single,
            &run,
            &tool_obligation,
            &token,
            "tool",
            "call-name",
            payload.clone(),
            &protection,
        ),
    )
    .await
    .expect("tool settlement must not borrow a second connection")
    .unwrap();
    let ToolResultCoordinatorOutcome::ContinueModel {
        result: Some(result),
        ..
    } = outcome
    else {
        panic!("protected tool must continue")
    };
    assert_eq!(
        ContextDependencies::from_metadata(&result.payload_json).unwrap(),
        *protection.dependencies()
    );
    assert!(matches!(
        record_and_settle_tool_result_with_output_protection(
            &single,
            &run,
            &tool_obligation,
            &token,
            "tool",
            "call-name",
            payload.clone(),
            &protection,
        )
        .await
        .unwrap(),
        ToolResultCoordinatorOutcome::DuplicateIdentical { .. }
    ));
    let stored_obligation =
        turn_obligations::get_tool_call_obligation(&single, &run.run_id, "call-name")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(stored_obligation.result_payload.as_ref().unwrap())
            .unwrap(),
        *protection.dependencies(),
    );
    let artifact = tokio::time::timeout(
        Duration::from_secs(5),
        tool_output_artifacts::create_tool_output_artifact_with_output_protection(
            &single,
            artifact_input(&run, conversation),
            &protection,
        ),
    )
    .await
    .expect("artifact registry/body writes must not borrow a second connection")
    .unwrap();
    for reference in [
        &artifact.artifact_ref,
        artifact.durable_artifact_ref.as_ref().unwrap(),
    ] {
        assert!(
            tool_output_artifacts::read_tool_output_artifact(
                &single,
                run.bear_id,
                &run.session_id,
                reference,
                0,
                1000,
            )
            .await
            .is_err(),
            "legacy read must not release protected content"
        );
        let read = tokio::time::timeout(
            Duration::from_secs(5),
            tool_output_artifacts::read_tool_output_artifact_with_output_protection(
                &single,
                run.bear_id,
                &run.session_id,
                reference,
                0,
                1000,
                &protection,
            ),
        )
        .await
        .expect("artifact read must not borrow a second connection")
        .unwrap();
        assert_eq!(read.content, "preferred-name settlement canary");
        assert_eq!(
            ContextDependencies::from_metadata(&read.metadata).unwrap(),
            *protection.dependencies()
        );
    }
    let reference = artifact.durable_artifact_ref.clone().unwrap();
    let registry_bear = run.bear_id;
    let registry = protection
        .authority_for_write()
        .unwrap()
        .unwrap()
        .with_pg(&single, move |connection| {
            Box::pin(async move {
                artifacts::get_artifact_metadata_on(connection, registry_bear, &reference).await
            })
        })
        .await
        .unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(&registry.metadata).unwrap(),
        *protection.dependencies()
    );
    let links = artifacts::list_artifact_links(
        &single,
        run.bear_id,
        "conversation",
        &conversation.to_string(),
    )
    .await
    .unwrap();
    assert!(!links.is_empty());
    assert!(links.iter().all(
        |link| ContextDependencies::from_metadata(&link.metadata).unwrap()
            == *protection.dependencies()
    ));
    let citations = artifacts::list_conversation_artifact_citations(
        &single,
        run.bear_id,
        &conversation.to_string(),
        artifacts::ArtifactAccessContext {
            bear_id: run.bear_id,
            user_id: Some(user),
        },
    )
    .await
    .unwrap();
    assert!(citations
        .iter()
        .all(|citation| !citation.readable && citation.title.is_none()));

    let other_conversation = persistence::ensure_conversation_for_external_id(
        &single,
        run.bear_id,
        Some(user),
        "other-settlement-conversation",
        None,
        None,
    )
    .await
    .unwrap();
    hats::bindings::bind_conversation_hat(&single, bear, other_conversation.id, hat)
        .await
        .unwrap();
    let other = output_protection(&single, &stores, bear, user, other_conversation.id).await;
    assert!(
        tool_output_artifacts::read_tool_output_artifact_with_output_protection(
            &single,
            run.bear_id,
            &run.session_id,
            &artifact.artifact_ref,
            0,
            1000,
            &other,
        )
        .await
        .is_err(),
        "another owned conversation is not this artifact's authority"
    );

    let review = personal_memory::inspect_personal_memory(&single, &stores, bear, user.into())
        .await
        .unwrap();
    personal_memory::apply_owner_memory_action(
        &single,
        &stores,
        bear,
        user.into(),
        &review.owner,
        personal_memory::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    )
    .await
    .unwrap();
    assert!(
        record_and_settle_tool_result_with_output_protection(
            &single,
            &run,
            &tool_obligation,
            &token,
            "tool",
            "call-name",
            payload,
            &protection,
        )
        .await
        .is_err(),
        "even a duplicate result requires current authority"
    );
    assert!(
        tool_output_artifacts::create_tool_output_artifact_with_output_protection(
            &single,
            artifact_input(&run, conversation),
            &protection,
        )
        .await
        .is_err(),
        "late artifact creation must be fenced out after erasure"
    );
    assert!(
        tool_output_artifacts::read_tool_output_artifact_with_output_protection(
            &single,
            run.bear_id,
            &run.session_id,
            &artifact.artifact_ref,
            0,
            1000,
            &protection,
        )
        .await
        .is_err(),
        "retained handles do not survive erasure"
    );
    single.close().await;
}
