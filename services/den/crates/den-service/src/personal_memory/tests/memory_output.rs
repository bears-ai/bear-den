use super::{
    test_support::{assert_denied, Fixture},
    PersonalOutputAuthority,
};
use crate::personal_memory as service;
use den_core::{
    context_dependencies::ContextDependencies, tools::memory::RoleMemoryEntryWrite,
    TurnExecutionOrigin,
};
use den_memory::{
    scoped::{self, MemoryReadGrant},
    AccessContext, MemorySource,
};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::time::Duration;
use uuid::Uuid;

fn entry() -> RoleMemoryEntryWrite {
    RoleMemoryEntryWrite {
        kind: "summary".into(),
        title: "Protected design convention".into(),
        body: "MemoryOutputCanary-6A14 is the reviewer's preferred form of address.".into(),
        tags: vec![],
        refs: None,
        lifecycle: None,
        source: None,
        author: None,
        conversation_id: None,
        session_id: None,
        client_session_id: None,
        conversation_selection: None,
        runtime_target: None,
        binding_id: None,
        profile: None,
        request_id: None,
    }
}

async fn prepared(f: &Fixture) -> PersonalOutputAuthority {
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
    let deps = ContextDependencies::personal_fact(f.bear, reference.active_fact_id().unwrap());
    PersonalOutputAuthority::new(mode, source, reference, f.stores.clone(), deps)
}

async fn authority(f: &Fixture) -> PersonalOutputAuthority {
    f.enable(f.owner).await;
    let candidate = f.stage_as(f.owner, f.conversation, f.source).await.unwrap();
    service::publish_preferred_name(&f.pool, &f.stores, f.bear, f.owner, candidate.id(), None)
        .await
        .unwrap();
    prepared(f).await
}

#[sqlx::test(migrations = "../../migrations")]
async fn protected_memory_append_and_access_use_retained_authority_without_nested_pool_fences(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let authority = authority(&f).await;
    let source = MemorySource::Conversation(f.conversation);
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*f.pool.connect_options()).clone())
        .await
        .unwrap();
    let record = tokio::time::timeout(
        Duration::from_secs(5),
        authority.append_personal_context_record(&single, source, "pair", entry()),
    )
    .await
    .expect("memory append must not reacquire its locked PG connection")
    .unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(&record.metadata_json).unwrap(),
        *authority.dependencies()
    );
    assert_eq!(authority.retained_binding().user_id(), f.owner);
    let access = authority
        .memory_access_context(&single, source)
        .await
        .unwrap();
    let store = f.store().await;
    let grant = MemoryReadGrant::new(source, Some(f.hat));
    let path = record.logical_path.as_deref().unwrap();
    assert_eq!(
        scoped::read_path(&store, grant, &access, path, 20)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        scoped::read_path(&store, grant, &AccessContext::empty(), path, 20)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(den_memory::fetch_record_by_id(&store, &record.memory_id)
        .await
        .unwrap()
        .is_none());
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
    assert_denied(authority.memory_access_context(&single, source).await);
    assert_denied(
        authority
            .append_personal_context_record(&single, source, "pair", entry())
            .await,
    );
    assert!(scoped::read_path(&store, grant, &access, path, 20)
        .await
        .unwrap()
        .is_empty());
    single.close().await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn memory_authority_preserves_generation_aba_and_denies_nonmatching_sources_before_io(
    pool: PgPool,
) {
    use den_memory::identity_reconnection::{
        commit_review, review_reconnection, review_revocation, ReplacementConsent,
    };
    let f = Fixture::new(pool).await;
    let old = authority(&f).await;
    let source = MemorySource::Conversation(f.conversation);
    let record = old
        .append_personal_context_record(&f.pool, source, "pair", entry())
        .await
        .unwrap();
    let access = old.memory_access_context(&f.pool, source).await.unwrap();
    let store = f.store().await;
    let binding = old.retained_binding().clone();
    let review = review_revocation(&store, f.other, binding.entity_id())
        .await
        .unwrap();
    commit_review(&store, &review, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    let reconnect = review_reconnection(&store, f.other, binding.entity_id(), f.owner)
        .await
        .unwrap();
    commit_review(&store, &reconnect, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    assert_denied(old.memory_access_context(&f.pool, source).await);
    assert_denied(
        old.append_personal_context_record(&f.pool, source, "pair", entry())
            .await,
    );
    let grant = MemoryReadGrant::new(source, Some(f.hat));
    let path = record.logical_path.as_deref().unwrap();
    assert!(scoped::read_path(&store, grant, &access, path, 20)
        .await
        .unwrap()
        .is_empty());
    let fresh = prepared(&f).await;
    assert_eq!(fresh.retained_binding().entity_id(), binding.entity_id());
    let current_access = fresh.memory_access_context(&f.pool, source).await.unwrap();
    assert_eq!(
        scoped::read_path(&store, grant, &current_access, path, 20)
            .await
            .unwrap()
            .len(),
        1
    );
    let closed = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    closed.close().await;
    for wrong_source in [
        MemorySource::Conversation(Uuid::new_v4()),
        MemorySource::WorkRun(Uuid::new_v4()),
        MemorySource::Intake(Uuid::new_v4()),
    ] {
        assert_denied(fresh.memory_access_context(&closed, wrong_source).await);
        assert_denied(
            fresh
                .append_personal_context_record(&closed, wrong_source, "pair", entry())
                .await,
        );
    }
}
