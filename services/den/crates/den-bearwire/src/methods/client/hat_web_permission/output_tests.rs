//! Reuses the existing policy test's owner/hat fixture; no test SQL shapes.
use super::*;
use den_core::{
    config::Config, context_dependencies::ContextDependencies, ArmatureAvailability,
    TurnExecutionOrigin,
};
use den_memory::MemoryStoreManager;
use den_service::personal_memory::{
    self as personal, PersonalContextMode, PersonalContextSource, PersonalOutputAuthority,
};
use serde_json::json;
use std::time::Duration;

pub(super) async fn assert_protected_grant_persistence(
    pool: &PgPool,
    bear: Uuid,
    user: i32,
    conversation: Uuid,
) {
    let directory = std::env::temp_dir().join(format!("hat-host-output-{}", Uuid::new_v4()));
    let mut config = Config::test_stub();
    config.bear_sqlite_data_dir = directory.to_string_lossy().into_owned();
    let stores = MemoryStoreManager::new(&config);
    let bear_id = BearId::new(bear);
    let user_id = UserId::new(user);
    let owner = personal::inspect_personal_memory(pool, &stores, bear_id, user_id)
        .await
        .unwrap();
    personal::apply_owner_memory_action(
        pool,
        &stores,
        bear_id,
        user_id,
        &owner.owner,
        personal::OwnerMemoryAction::SetCapture(true),
    )
    .await
    .unwrap();
    let candidate = personal::stage_owner_preferred_name(
        pool,
        &stores,
        bear_id,
        user_id,
        Uuid::new_v4(),
        personal::PreferredName::new("Policy owner").unwrap(),
    )
    .await
    .unwrap();
    let published =
        personal::publish_preferred_name(pool, &stores, bear_id, user_id, candidate.id(), None)
            .await
            .unwrap();
    let source = PersonalContextSource {
        bear_id,
        user_id,
        conversation_id: conversation,
        origin: TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
    };
    let mode = PersonalContextMode::OwnerApprovedPreferredName;
    let reference = personal::prepare_personal_context(pool, &stores, mode, source)
        .await
        .unwrap()
        .unwrap();
    let dependencies = ContextDependencies::personal_fact(bear_id, published.fact_id);
    let authority = PersonalOutputAuthority::new(
        mode,
        source,
        reference,
        stores.clone(),
        dependencies.clone(),
    );
    let protection = ConversationOutputProtection::new(dependencies.clone(), Some(authority));
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let url = "https://protected.example.com/docs";
    let mut payload = json!({"tool_name":"web_fetch","arguments":{"url":url}});
    dependencies.attach_to_metadata(&mut payload).unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        persist_with_output_protection(
            &single,
            bear,
            user,
            "hat-acp-owned",
            "client-admin",
            &payload,
            &protection,
        ),
    )
    .await
    .expect("protected host grants must use one connection")
    .unwrap();
    assert!(access::has_web_fetch_grants_for_own_conversation(
        pool,
        bear_id,
        conversation,
        user_id,
        url
    )
    .await
    .unwrap());
    let missing = persist_with_output_protection(
        &single,
        bear,
        user,
        "hat-acp-owned",
        "client-admin",
        &payload,
        &ConversationOutputProtection::default(),
    )
    .await;
    assert!(matches!(missing, Err(CustomError::Authorization(_))));
    personal::retract_preferred_name(pool, &stores, bear_id, user_id, published.fact_id)
        .await
        .unwrap();
    let stale_url = "https://revoked.example.com/docs";
    payload["arguments"]["url"] = json!(stale_url);
    assert!(matches!(
        persist_with_output_protection(
            &single,
            bear,
            user,
            "hat-acp-owned",
            "client-admin",
            &payload,
            &protection
        )
        .await,
        Err(CustomError::Authorization(_))
    ));
    assert!(!access::has_web_fetch_grants_for_own_conversation(
        pool,
        bear_id,
        conversation,
        user_id,
        stale_url
    )
    .await
    .unwrap());
    single.close().await;
    drop(protection);
    drop(stores);
    let _ = std::fs::remove_dir_all(directory);
}
