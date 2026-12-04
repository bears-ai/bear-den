use super::*;
use den_core::{config::Config, ArmatureAvailability};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[tokio::test]
async fn disabled_and_nonhuman_preparation_allocates_no_identity_or_sqlite_store() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://localhost:1/unused")
        .unwrap();
    pool.close().await;
    let mut config = Config::test_stub();
    assert!(!config.personal_memory_recall_enabled);
    let directory = std::env::temp_dir().join(format!("runtime-recall-unused-{}", Uuid::new_v4()));
    config.bear_sqlite_data_dir = directory.to_string_lossy().into_owned();
    let stores = MemoryStoreManager::new(&config);
    let mut session = crate::agent_loop::source_admission::tests::test_session(
        Uuid::new_v4(),
        1,
        "conversation",
        "client",
        "run",
    );
    for origin in [
        TurnExecutionOrigin::ChannelConversation,
        TurnExecutionOrigin::BrowserTaskSession,
        TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
        TurnExecutionOrigin::AuthorizedWorkRun(ArmatureAvailability::Connected),
        TurnExecutionOrigin::InternalCuration,
        TurnExecutionOrigin::InboundObservation,
    ] {
        session.origin = origin;
        assert!(RuntimePersonalRecall::prepare(
            &pool,
            &stores,
            PersonalContextMode::DefaultDisabled,
            (&session).into()
        )
        .await
        .unwrap()
        .is_none());
        if !is_human_origin(origin) {
            assert!(RuntimePersonalRecall::prepare(
                &pool,
                &stores,
                PersonalContextMode::OwnerApprovedPreferredName,
                (&session).into()
            )
            .await
            .unwrap()
            .is_none());
        }
    }
    assert!(!directory.exists());
}

#[test]
fn omitted_history_alone_prevents_generic_compaction() {
    let mut session = crate::agent_loop::source_admission::tests::test_session(
        Uuid::new_v4(),
        1,
        "conversation",
        "client",
        "run",
    );
    assert!(!bypass_compaction(&session));
    session.protected_history = true;
    assert!(session.context_dependencies.is_empty());
    assert!(bypass_compaction(&session));
}
