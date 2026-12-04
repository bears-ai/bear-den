use super::*;
use crate::{scoped::MemoryReadGrant, tools::SqliteMemoryEntryWrite, MemoryRecordRow};
use den_core::context_dependencies::ContextDependencies;

#[path = "derived_erasure.rs"]
mod erasure;
#[path = "derived_reads.rs"]
mod reads;

const NAME: &str = "DerivedNameSentinel-9B72";
const PRIVATE_METADATA: &str = "DerivedMetadataSentinel-6A14";

fn dependencies(store: &BearMemoryStore, fact_id: PersonalFactId) -> ContextDependencies {
    ContextDependencies::personal_fact(store.bear_id().into(), fact_id)
}

async fn append(
    store: &BearMemoryStore,
    owner: &AuthenticatedUserEntity,
    expected: Option<PersonalFactVersion>,
    source: Note,
    deps: &ContextDependencies,
) -> Result<MemoryRecordRow, DenError> {
    let tags = vec![PRIVATE_METADATA.to_owned()];
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        store.append_personal_context_record(
            owner,
            expected,
            source.conversation,
            "pair",
            SqliteMemoryEntryWrite {
                kind: "summary",
                title: PRIVATE_METADATA,
                body: NAME,
                tags: &tags,
                refs: Some(json!({"private": PRIVATE_METADATA})),
                lifecycle: Some(json!({"status": "active", "reason": PRIVATE_METADATA})),
                source: Some(json!({"private": PRIVATE_METADATA})),
                author: Some(PRIVATE_METADATA.into()),
            },
            deps,
        ),
    )
    .await
    .expect("protected append must not reacquire its one-connection pool")
}

async fn read(
    store: &BearMemoryStore,
    source: Note,
    note: &MemoryRecordRow,
    access: &AccessContext,
) -> Vec<MemoryRecordRow> {
    crate::scoped::read_path(
        store,
        MemoryReadGrant::new(MemorySource::Conversation(source.conversation), None),
        access,
        note.logical_path.as_deref().unwrap(),
        100,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn protected_append_is_atomic_owner_qualified_and_retains_actual_input_dependencies() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let bob = opted_in(&store, BOB).await;
    let source = note(&store).await;
    let first = publish(&store, &alice, source, "First", None).await;
    let old = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let current = publish(&store, &alice, source, NAME, Some(first.fact_id)).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let deps = dependencies(&store, current.fact_id);
    let before = all_state(&store).await;
    denied(append(&store, &alice, old, source, &deps).await);
    denied(
        append(
            &store,
            &alice,
            expected,
            source,
            &dependencies(&store, first.fact_id),
        )
        .await,
    );
    denied(append(&store, &bob, None, source, &deps).await);
    denied(
        append(
            &store,
            &alice,
            expected,
            source,
            &ContextDependencies::personal_fact(Uuid::new_v4().into(), current.fact_id),
        )
        .await,
    );
    let mut stale = alice.clone();
    stale.authority_generation += 1;
    denied(append(&store, &stale, expected, source, &deps).await);
    let wrong_bear = BearMemoryStore::new(Uuid::new_v4(), store.pool().clone());
    denied(append(&wrong_bear, &alice, expected, source, &deps).await);
    assert_eq!(all_state(&store).await, before);

    let record = append(&store, &alice, expected, source, &deps)
        .await
        .unwrap();
    assert_eq!(record.scope_type, crate::MemoryScopeType::SourceLocal);
    assert_eq!(
        record.logical_path.as_deref(),
        Some(
            LogicalMemoryPath::source_local(
                MemorySource::Conversation(source.conversation),
                "summary"
            )
            .to_logical_path()
            .as_str(),
        )
    );
    assert_eq!(
        ContextDependencies::from_metadata(&record.metadata_json).unwrap(),
        deps
    );
    assert!(!record.metadata_json["den_context_dependencies"]
        .to_string()
        .contains(NAME));
    assert!(!record.metadata_json["den_context_dependencies"]
        .to_string()
        .contains(PRIVATE_METADATA));
    let actual = read(
        &store,
        source,
        &record,
        &AccessContext::for_authenticated_user(&alice),
    )
    .await;
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0].memory_id, record.memory_id);
    assert!(actual[0].content_text.contains(NAME));
}
