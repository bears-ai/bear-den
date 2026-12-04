//! Lifecycle contracts use existing fixtures and production APIs only, never test SQL.
use super::*;
use crate::{
    agent_loop::{source_admission::tests::fixture, AgentLoopSession},
    bearwire_events, turn_obligations, turn_runs, turn_steps,
};
use den_core::{
    config::Config, context_dependencies::ContextDependencies, ids::PersonalFactId,
    TurnExecutionOrigin,
};
use den_memory::MemoryStoreManager;
use den_service::personal_memory::{self, PersonalOutputAuthority};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::{path::PathBuf, time::Duration};

struct MemoryDirectory(PathBuf);
impl Drop for MemoryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn pending_run(pool: &PgPool, source: &AgentLoopSession) -> TurnRunRow {
    let run = turn_runs::create_run(
        pool,
        &format!("lifecycle-{}", Uuid::new_v4()),
        &source.client_session_id,
        source.bear_id,
        source.user_id.unwrap(),
    )
    .await
    .unwrap();
    let step = turn_steps::ensure_active_step(pool, &run.run_id)
        .await
        .unwrap();
    turn_obligations::upsert_tool_result_obligation_for_step(
        pool,
        &run.run_id,
        &run.session_id,
        Some(step.id),
        "pending-call",
        None,
        json!({"tool_name":"fs_read_text_file", "arguments":{"path":"file.txt"}}),
    )
    .await
    .unwrap();
    run
}

async fn finish(
    pool: &PgPool,
    run: &TurnRunRow,
    state: TurnRunState,
    reason: Option<FocusedExecutionTransitionReason>,
    data: Value,
    protection: &ConversationOutputProtection,
) -> Result<Option<FinishRunResult>, DenError> {
    match (state, reason) {
        (TurnRunState::Completed, None) => {
            complete_run_with_output_protection(
                pool,
                &run.session_id,
                &run.run_id,
                run.bear_id,
                run.user_id,
                Some("private terminal reason canary"),
                data,
                protection,
            )
            .await
        }
        (TurnRunState::Failed, None) => {
            fail_run_with_output_protection(
                pool,
                &run.session_id,
                &run.run_id,
                run.bear_id,
                run.user_id,
                "private terminal reason canary",
                data,
                protection,
            )
            .await
        }
        (TurnRunState::Cancelled, None) => {
            cancel_run_with_output_protection(
                pool,
                &run.session_id,
                &run.run_id,
                run.bear_id,
                run.user_id,
                "private terminal reason canary",
                data,
                protection,
            )
            .await
        }
        (TurnRunState::Failed, Some(reason)) => {
            fail_run_with_transition_reason_with_output_protection(
                pool,
                &run.session_id,
                &run.run_id,
                run.bear_id,
                run.user_id,
                "private terminal reason canary",
                data,
                reason,
                protection,
            )
            .await
        }
        (TurnRunState::Cancelled, Some(reason)) => {
            cancel_run_with_transition_reason_with_output_protection(
                pool,
                &run.session_id,
                &run.run_id,
                run.bear_id,
                run.user_id,
                "private terminal reason canary",
                data,
                reason,
                protection,
            )
            .await
        }
        _ => unreachable!("terminal test case"),
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn ordinary_terminal_apis_keep_settlement_and_duplicate_semantics(pool: PgPool) {
    let (source, _, _) = fixture(&pool).await;
    for state in [
        TurnRunState::Completed,
        TurnRunState::Failed,
        TurnRunState::Cancelled,
    ] {
        let run = pending_run(&pool, &source).await;
        let result = match state {
            TurnRunState::Completed => {
                complete_run(
                    &pool,
                    &run.session_id,
                    &run.run_id,
                    run.bear_id,
                    run.user_id,
                    Some("ordinary reason"),
                    json!({"detail":"ordinary output"}),
                )
                .await
            }
            TurnRunState::Failed => {
                fail_run(
                    &pool,
                    &run.session_id,
                    &run.run_id,
                    run.bear_id,
                    run.user_id,
                    "ordinary reason",
                    json!({"detail":"ordinary output"}),
                )
                .await
            }
            TurnRunState::Cancelled => {
                cancel_run(
                    &pool,
                    &run.session_id,
                    &run.run_id,
                    run.bear_id,
                    run.user_id,
                    "ordinary reason",
                    json!({"detail":"ordinary output"}),
                )
                .await
            }
            _ => unreachable!(),
        }
        .unwrap()
        .unwrap();
        assert_eq!(result.settled_obligations, 1);
        assert_eq!(result.settled_steps, 1);
        let stored = turn_runs::get_run(&pool, &run.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, state.as_str());
        assert_eq!(stored.terminal_reason.as_deref(), Some("ordinary reason"));
        assert!(
            turn_obligations::open_client_obligations_for_run(&pool, &run.run_id)
                .await
                .unwrap()
                .is_empty()
        );
        let events = bearwire_events::list_bearwire_events_for_run(&pool, &run.run_id, 10)
            .await
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event.data["detail"], "ordinary output");
        assert!(finish(
            &pool,
            &run,
            state,
            None,
            json!({}),
            &ConversationOutputProtection::default()
        )
        .await
        .unwrap()
        .is_none());
        assert_eq!(
            bearwire_events::list_bearwire_events_for_run(&pool, &run.run_id, 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn protected_terminal_apis_use_one_connection_and_fence_late_erased_details(pool: PgPool) {
    let (source, conversation, _) = fixture(&pool).await;
    let directory =
        MemoryDirectory(std::env::temp_dir().join(format!("lifecycle-{}", Uuid::new_v4())));
    let mut config = Config::test_stub();
    config.bear_sqlite_data_dir = directory.0.to_string_lossy().into_owned();
    let stores = MemoryStoreManager::new(&config);
    let bear = source.bear_id.into();
    let user = source.user_id.unwrap().into();
    personal_memory::set_capture_enabled(&pool, &stores, bear, user, true)
        .await
        .unwrap();
    let candidate = personal_memory::stage_owner_preferred_name(
        &pool,
        &stores,
        bear,
        user,
        Uuid::new_v4(),
        personal_memory::PreferredName::new("Lifecycle Canary").unwrap(),
    )
    .await
    .unwrap();
    let published =
        personal_memory::publish_preferred_name(&pool, &stores, bear, user, candidate.id(), None)
            .await
            .unwrap();
    let mode = personal_memory::PersonalContextMode::OwnerApprovedPreferredName;
    let context = personal_memory::PersonalContextSource {
        bear_id: bear,
        user_id: user,
        conversation_id: conversation,
        origin: TurnExecutionOrigin::ChannelConversation,
    };
    let reference = personal_memory::prepare_personal_context(&pool, &stores, mode, context)
        .await
        .unwrap()
        .unwrap();
    let dependencies = ContextDependencies::personal_fact(bear, published.fact_id);
    let authority = PersonalOutputAuthority::new(
        mode,
        context,
        reference,
        stores.clone(),
        dependencies.clone(),
    );
    let protection = ConversationOutputProtection::new(dependencies, Some(authority));
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    for (state, transition) in [
        (TurnRunState::Completed, None),
        (TurnRunState::Failed, None),
        (TurnRunState::Cancelled, None),
        (
            TurnRunState::Failed,
            Some(FocusedExecutionTransitionReason::RunFailed),
        ),
        (
            TurnRunState::Cancelled,
            Some(FocusedExecutionTransitionReason::SteeringInterrupted),
        ),
    ] {
        let run = pending_run(&single, &source).await;
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            finish(
                &single,
                &run,
                state,
                transition,
                json!({"detail":"protected terminal event canary"}),
                &protection,
            ),
        )
        .await
        .expect("terminal settlement must not acquire a second connection")
        .unwrap()
        .unwrap();
        assert_eq!(result.settled_obligations, 1);
        assert_eq!(result.settled_steps, 1);
        let stored = turn_runs::get_run(&single, &run.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, state.as_str());
        assert_eq!(stored.terminal_reason.as_deref(), Some(state.as_str()));
        let events = bearwire_events::list_bearwire_events_for_run(&single, &run.run_id, 10)
            .await
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].event.data["detail"],
            "protected terminal event canary"
        );
        assert!(events[0]
            .event
            .data
            .get("den_context_dependencies")
            .is_none());
        assert!(finish(&single, &run, state, None, json!({}), &protection)
            .await
            .unwrap()
            .is_none());
    }
    let late = pending_run(&single, &source).await;
    let inspection = personal_memory::inspect_personal_memory(&single, &stores, bear, user)
        .await
        .unwrap();
    personal_memory::apply_owner_memory_action(
        &single,
        &stores,
        bear,
        user,
        &inspection.owner,
        personal_memory::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    )
    .await
    .unwrap();
    let remaining =
        bearwire_events::list_bearwire_events_after(&single, &source.client_session_id, None, 100)
            .await
            .unwrap();
    assert!(
        remaining.is_empty(),
        "terminal details must have storage-envelope dependencies for erasure"
    );
    for state in [
        TurnRunState::Completed,
        TurnRunState::Failed,
        TurnRunState::Cancelled,
    ] {
        assert!(matches!(
            finish(
                &single,
                &late,
                state,
                None,
                json!({"detail":"late private details"}),
                &protection,
            )
            .await,
            Err(DenError::Authorization(_))
        ));
    }
    assert_eq!(
        turn_runs::get_run(&single, &late.run_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        TurnRunState::Accepted.as_str()
    );
    assert!(
        bearwire_events::list_bearwire_events_for_run(&single, &late.run_id, 10)
            .await
            .unwrap()
            .is_empty()
    );
    single.close().await;
}

#[tokio::test]
async fn missing_or_invalid_authority_and_unowned_markers_fail_before_pool_access() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    pool.close().await;
    let bear = Uuid::new_v4();
    let dependencies =
        ContextDependencies::personal_fact(bear.into(), PersonalFactId(Uuid::new_v4()));
    let missing = ConversationOutputProtection::new(dependencies.clone(), None);
    assert!(matches!(
        complete_run_with_output_protection(
            &pool,
            "session",
            "run",
            bear,
            1,
            None,
            json!({}),
            &missing,
        )
        .await,
        Err(DenError::Authorization(_))
    ));
    let mut invalid = ConversationOutputProtection::default();
    invalid.invalidate();
    assert!(matches!(
        fail_run_with_output_protection(
            &pool,
            "session",
            "run",
            bear,
            1,
            "reason",
            json!({}),
            &invalid,
        )
        .await,
        Err(DenError::Authorization(_))
    ));
    let mut forged = json!({});
    dependencies.attach_to_metadata(&mut forged).unwrap();
    assert!(matches!(
        cancel_run_with_output_protection(
            &pool,
            "session",
            "run",
            bear,
            1,
            "reason",
            forged,
            &ConversationOutputProtection::default(),
        )
        .await,
        Err(DenError::Authorization(_))
    ));
}

#[sqlx::test(migrations = "../../migrations")]
async fn terminal_settlement_rechecks_the_persisted_owner_before_any_write(pool: PgPool) {
    let (source, _, _) = fixture(&pool).await;
    let run = pending_run(&pool, &source).await;
    assert!(matches!(
        complete_run(
            &pool,
            &run.session_id,
            &run.run_id,
            Uuid::new_v4(),
            run.user_id,
            None,
            json!({"detail":"must not persist"}),
        )
        .await,
        Err(DenError::Authorization(_))
    ));
    assert_eq!(
        turn_runs::get_run(&pool, &run.run_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        TurnRunState::Accepted.as_str()
    );
    assert!(
        bearwire_events::list_bearwire_events_for_run(&pool, &run.run_id, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
