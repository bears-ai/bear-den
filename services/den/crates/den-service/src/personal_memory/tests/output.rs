use super::{
    test_support::{assert_denied, Fixture},
    PersonalOutputAuthority,
};
use crate::{
    conversation::{
        events::ConversationOutputProtection, message_types::ConversationMessageWrite, persistence,
    },
    personal_memory as service,
};
use den_core::{context_dependencies::ContextDependencies, TurnExecutionOrigin};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use uuid::Uuid;

async fn authority(f: &Fixture) -> PersonalOutputAuthority {
    f.enable(f.owner).await;
    let candidate = f.stage_as(f.owner, f.conversation, f.source).await.unwrap();
    let published =
        service::publish_preferred_name(&f.pool, &f.stores, f.bear, f.owner, candidate.id(), None)
            .await
            .unwrap();
    let source = service::PersonalContextSource {
        bear_id: f.bear,
        user_id: f.owner,
        conversation_id: f.conversation,
        origin: TurnExecutionOrigin::ChannelConversation,
    };
    let mode = service::PersonalContextMode::OwnerApprovedPreferredName;
    let reference = service::prepare_personal_context(&f.pool, &f.stores, mode, source)
        .await
        .unwrap()
        .unwrap();
    PersonalOutputAuthority::new(
        mode,
        source,
        reference,
        f.stores.clone(),
        ContextDependencies::personal_fact(f.bear, published.fact_id),
    )
}

#[sqlx::test(migrations = "../../migrations")]
async fn protected_append_uses_one_connection_and_late_erased_output_never_enters_callback(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let authority = authority(&f).await;
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*f.pool.connect_options()).clone())
        .await
        .unwrap();
    let protection = ConversationOutputProtection::new(
        authority.dependencies().clone(),
        Some(authority.clone()),
    );
    let message = ConversationMessageWrite::assistant_turn(
        "protected output canary",
        json!({"request_id":"output-test"}),
    )
    .with_source_event_id(Some("output-test".into()));
    tokio::time::timeout(
        Duration::from_secs(5),
        protection.append_message(&single, f.conversation, &message),
    )
    .await
    .expect("protected output must not borrow a second connection")
    .unwrap();
    let rows = persistence::list_messages_page(&single, f.conversation, None, 100)
        .await
        .unwrap();
    assert!(rows
        .iter()
        .any(|row| row.content_text == "protected output canary"
            && row.require_unrestricted_model_reuse().is_err()));
    let reviewed = service::inspect_personal_memory(&single, &f.stores, f.bear, f.owner)
        .await
        .unwrap();
    service::apply_owner_memory_action(
        &single,
        &f.stores,
        f.bear,
        f.owner,
        &reviewed.owner,
        service::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    )
    .await
    .unwrap();
    let entered = Arc::new(AtomicBool::new(false));
    let callback_entered = entered.clone();
    assert_denied(
        authority
            .with_pg(&single, move |_connection| {
                Box::pin(async move {
                    callback_entered.store(true, Ordering::SeqCst);
                    Ok(())
                })
            })
            .await,
    );
    assert!(!entered.load(Ordering::SeqCst));
    assert_denied(
        protection
            .append_message(&single, f.conversation, &message)
            .await,
    );
    let rows = persistence::list_messages_page(&single, f.conversation, None, 100)
        .await
        .unwrap();
    assert!(rows
        .iter()
        .all(|row| !row.content_text.contains("protected output canary")
            && !row
                .content_json
                .to_string()
                .contains("protected output canary")));
    single.close().await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn cancelled_caller_keeps_output_fenced_until_commit_then_erasure_removes_it(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let authority = authority(&f).await;
    let reviewed = service::inspect_personal_memory(&f.pool, &f.stores, f.bear, f.owner)
        .await
        .unwrap();
    let mut message =
        ConversationMessageWrite::assistant_turn("cancelled writer canary", json!({}));
    authority
        .dependencies()
        .attach_to_metadata(&mut message.content_json)
        .unwrap();
    let conversation = f.conversation;
    let writer_pool = f.pool.clone();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let writer = tokio::spawn(async move {
        authority
            .with_pg(&writer_pool, move |connection| {
                Box::pin(async move {
                    let _ = entered_tx.send(());
                    release_rx.await.map_err(|_| {
                        den_core::DenError::System("test writer was not released".into())
                    })?;
                    persistence::append_message_on(connection, conversation, &message).await
                })
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .unwrap()
        .unwrap();
    writer.abort();
    let erase = service::apply_owner_memory_action(
        &f.pool,
        &f.stores,
        f.bear,
        f.owner,
        &reviewed.owner,
        service::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    );
    tokio::pin!(erase);
    assert!(tokio::time::timeout(Duration::from_millis(50), &mut erase)
        .await
        .is_err());
    release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), erase)
        .await
        .unwrap()
        .unwrap();
    let rows = persistence::list_messages_page(&f.pool, f.conversation, None, 100)
        .await
        .unwrap();
    assert!(rows
        .iter()
        .all(|row| !row.content_text.contains("cancelled writer canary")
            && !row
                .content_json
                .to_string()
                .contains("cancelled writer canary")));
}

#[tokio::test]
async fn missing_or_invalid_authority_is_rejected_before_pool_access() {
    let dependencies = ContextDependencies::personal_fact(
        Uuid::from_u128(1).into(),
        den_core::ids::PersonalFactId(Uuid::from_u128(2)),
    );
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    pool.close().await;
    let mut protection = ConversationOutputProtection::new(dependencies.clone(), None);
    let message = ConversationMessageWrite::assistant_turn("must not persist", json!({}));
    assert_denied(
        protection
            .append_message(&pool, Uuid::new_v4(), &message)
            .await,
    );
    assert!(protection.observe(&dependencies, None).is_err());
    assert!(protection
        .observe(&ContextDependencies::default(), None)
        .is_err());
    assert!(protection.protect_metadata(&mut json!({})).is_err());
    assert!(ConversationOutputProtection::default()
        .protect_metadata(&mut json!({"den_context_dependencies":null}))
        .is_err());
}
