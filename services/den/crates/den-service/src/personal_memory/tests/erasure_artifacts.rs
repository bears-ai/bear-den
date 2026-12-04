//! No test SQL: body/registry creation and reads use the existing artifact APIs.
use super::super::{
    acknowledge_committed, prepare_pending,
    test_support::{new_bear, Fixture},
    ErasureScope,
};
use super::{clean_on, metadata_tombstone};
use crate::{
    artifacts::{
        self, ArtifactMetadata, ArtifactReader, ArtifactRef, ArtifactStorageKind,
        ArtifactVisibility,
    },
    bears::db,
    personal_memory::{self as service, authority},
};
use den_core::{
    context_dependencies::ContextDependencies,
    ids::{BearId, PersonalFactId, UserId},
    RuntimeContextLabel,
};
use den_memory::{personal_candidates, personal_erasure, AuthenticatedUserEntity, BearMemoryStore};
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::time::Duration;
use uuid::Uuid;

const CANARY: &str = "Erasure body canary";

fn marked(dependencies: &ContextDependencies, mut value: Value) -> Value {
    dependencies.attach_to_metadata(&mut value).unwrap();
    value
}

async fn publish(f: &Fixture, user: UserId) -> service::PublicationReceipt {
    f.enable(user).await;
    let candidate = service::stage_owner_preferred_name(
        &f.pool,
        &f.stores,
        f.bear,
        user,
        Uuid::new_v4(),
        service::PreferredName::new(CANARY).unwrap(),
    )
    .await
    .unwrap();
    service::publish_preferred_name(&f.pool, &f.stores, f.bear, user, candidate.id(), None)
        .await
        .unwrap()
}

async fn artifact(
    f: &Fixture,
    bear: BearId,
    user: UserId,
    metadata: Value,
    payload: Value,
    link_metadata: Value,
) -> ArtifactMetadata {
    let record = artifacts::create_json_artifact(
        &f.pool,
        artifacts::CreateJsonArtifactInput {
            reserve: artifacts::ReserveArtifactInput {
                bear_id: bear.as_uuid(),
                created_by_user_id: Some(user.get()),
                owner_profile: RuntimeContextLabel::ArmatureConversation,
                kind: "tool_output".into(),
                title: Some(CANARY.into()),
                summary: Some(CANARY.into()),
                content_type: Some("application/json".into()),
                storage_kind: ArtifactStorageKind::DbText,
                visibility: ArtifactVisibility::SameUser,
                provenance: json!({"copy":CANARY}),
                metadata,
                expires_at: None,
            },
            payload,
        },
    )
    .await
    .unwrap();
    if bear == f.bear {
        artifacts::attach_conversation_artifact(
            &f.pool,
            artifacts::AttachConversationArtifactInput {
                artifact_ref: record.artifact_ref.clone(),
                bear_id: bear.as_uuid(),
                conversation_id: f.conversation.to_string(),
                role: "output".into(),
                metadata: link_metadata,
                created_by_user_id: Some(user.get()),
            },
        )
        .await
        .unwrap();
    }
    record
}

async fn raw_metadata(pool: &PgPool, artifact: &ArtifactMetadata) -> ArtifactMetadata {
    let mut connection = pool.acquire().await.unwrap();
    artifacts::get_artifact_metadata_on(&mut connection, artifact.bear_id, &artifact.artifact_ref)
        .await
        .unwrap()
}

async fn payload(pool: &PgPool, record: &ArtifactMetadata, user: UserId) -> Value {
    artifacts::json_content_for_reader(
        pool,
        &ArtifactRef::parse(&record.artifact_ref).unwrap(),
        ArtifactReader::Human(user),
    )
    .await
    .unwrap()
}

async fn pending_erasure(
    f: &Fixture,
    fact_id: PersonalFactId,
) -> (
    BearMemoryStore,
    AuthenticatedUserEntity,
    personal_erasure::PersonalErasureReceipt,
) {
    let store = f.store().await;
    let binding = f.binding(f.owner).await;
    let candidate = personal_candidates::list_candidates(&store, &binding, 1)
        .await
        .unwrap()[0]
        .id();
    let capture = personal_candidates::capture_setting(&store, &binding)
        .await
        .unwrap();
    let receipt = personal_erasure::erase_preferred_name_memory(
        &store,
        &binding,
        Uuid::new_v4(),
        Some(fact_id),
        Some(candidate),
        capture.revision,
    )
    .await
    .unwrap();
    (store, binding, receipt)
}

fn receipt_tombstone(bear: BearId, receipt: &personal_erasure::PersonalErasureReceipt) -> Value {
    let dependencies: ContextDependencies = receipt
        .affected_fact_ids
        .iter()
        .map(|fact| (bear, *fact))
        .collect();
    marked(&dependencies, json!({}))
}

#[test]
fn tombstones_keep_only_parsed_value_free_locators() {
    let bear = Uuid::new_v4();
    let legacy = Uuid::new_v4();
    let conversation = Uuid::new_v4();
    let owner = json!({"bear_id":bear,"user_id":7,"conversation_id":conversation});
    let tombstone = marked(
        &ContextDependencies::personal_fact(bear.into(), PersonalFactId(Uuid::new_v4())),
        json!({}),
    );
    let clean = metadata_tombstone(
        &json!({
            "legacy_tool_output_id":legacy,"den_tool_output_owner":owner,"copied_name":CANARY,
        }),
        &tombstone,
    );
    assert_eq!(clean["legacy_tool_output_id"], json!(legacy));
    assert_eq!(clean["den_tool_output_owner"], owner);
    assert!(!clean.to_string().contains(CANARY));
    assert_eq!(
        metadata_tombstone(
            &json!({
                "legacy_tool_output_id":CANARY,
                "den_tool_output_owner":{"bear_id":CANARY,"user_id":CANARY,"conversation_id":CANARY},
                "tool_result":CANARY,
            }),
            &tombstone
        ),
        tombstone
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn registry_and_body_marks_remove_actual_payloads_but_keep_other_owners_and_human_sources(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let alice = publish(&f, f.owner).await;
    let bob = publish(&f, f.other).await;
    let alice_dep = ContextDependencies::personal_fact(f.bear, alice.fact_id);
    let bob_dep = ContextDependencies::personal_fact(f.bear, bob.fact_id);
    let legacy = Uuid::new_v4();
    let owner_locator = json!({
        "bear_id":f.bear.as_uuid(),"user_id":f.owner.get(),"conversation_id":f.conversation,
    });
    let registry_marked = artifact(
        &f,
        f.bear,
        f.owner,
        marked(
            &alice_dep,
            json!({
                "legacy_tool_output_id":legacy,"den_tool_output_owner":owner_locator,"copy":CANARY,
            }),
        ),
        json!([{"body":CANARY}]),
        marked(&alice_dep, json!({"copy":CANARY})),
    )
    .await;
    let body_marked = artifact(
        &f,
        f.bear,
        f.owner,
        json!({"copy":CANARY}),
        marked(&alice_dep, json!({"body":CANARY})),
        marked(&alice_dep, json!({"copy":CANARY})),
    )
    .await;
    // Same literal value, different dependency: erasure is not a substring scrub.
    let bobs = artifact(
        &f,
        f.bear,
        f.other,
        marked(&bob_dep, json!({"copy":CANARY})),
        marked(&bob_dep, json!({"body":CANARY})),
        marked(&bob_dep, json!({"copy":CANARY})),
    )
    .await;
    let human_source = artifact(
        &f,
        f.bear,
        f.owner,
        json!({"original":true}),
        json!({"body":CANARY}),
        marked(&alice_dep, json!({"derived_link_note":CANARY})),
    )
    .await;
    let other_bear = new_bear(&f.pool, "erasure-other-bear").await;
    db::grant_membership(
        &f.pool,
        f.owner.get(),
        other_bear.as_uuid(),
        Some(db::BEAR_ROLE_MEMBER),
    )
    .await
    .unwrap();
    let foreign = artifact(
        &f,
        other_bear,
        f.owner,
        marked(&alice_dep, json!({"copy":CANARY})),
        marked(&alice_dep, json!({"body":CANARY})),
        marked(&alice_dep, json!({"copy":CANARY})),
    )
    .await;
    let foreign_dependency = ContextDependencies::personal_fact(other_bear, alice.fact_id);
    let foreign_reference = artifact(
        &f,
        f.bear,
        f.owner,
        marked(&foreign_dependency, json!({"copy":CANARY})),
        marked(&foreign_dependency, json!({"body":CANARY})),
        marked(&foreign_dependency, json!({"copy":CANARY})),
    )
    .await;
    let before_human = payload(&f.pool, &human_source, f.owner).await;
    let links_before = artifacts::list_artifact_links(
        &f.pool,
        f.bear.as_uuid(),
        "conversation",
        &f.conversation.to_string(),
    )
    .await
    .unwrap();
    let (store, binding, receipt) = pending_erasure(&f, alice.fact_id).await;
    let ids: Vec<_> = receipt
        .affected_fact_ids
        .iter()
        .map(ToString::to_string)
        .collect();
    let tombstone = receipt_tombstone(f.bear, &receipt);
    let scope = ErasureScope {
        bear_id: f.bear,
        fact_ids: &ids,
        tombstone: &tombstone,
    };
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(f.pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut locked = authority::lock_member(&single, f.bear, f.owner)
            .await
            .unwrap();
        let counts = clean_on(locked.connection(), &scope).await.unwrap();
        assert_eq!(counts.artifact_records, 2);
        assert_eq!(
            counts.json_payloads, 2,
            "marked registry and body-only copies both have real bodies removed"
        );
        assert_eq!(
            counts.links, 3,
            "a marked link must not erase its unmarked human parent"
        );
        let repeated = clean_on(locked.connection(), &scope).await.unwrap();
        assert_eq!(repeated.json_payloads, 0, "payload removal is idempotent");
        let prepared = prepare_pending(&mut locked, &store, &binding)
            .await
            .unwrap();
        locked.commit().await.unwrap();
        acknowledge_committed(&single, &store, &binding, &prepared)
            .await
            .unwrap();
    })
    .await
    .expect("registry/body cleanup must not acquire another connection");

    for original in [&registry_marked, &body_marked] {
        let erased = raw_metadata(&single, original).await;
        assert_eq!(erased.id, original.id);
        assert_eq!(erased.artifact_ref, original.artifact_ref);
        assert_eq!(erased.created_by_user_id, original.created_by_user_id);
        assert_eq!(erased.created_at, original.created_at);
        assert_eq!(
            erased.lifecycle, original.lifecycle,
            "retention/audit state is not rewritten"
        );
        assert_eq!(erased.storage_key, original.storage_key);
        assert!(
            erased.title.is_none() && erased.summary.is_none() && erased.content_type.is_none()
        );
        assert_eq!(erased.provenance, json!({}));
        assert_eq!(erased.content_bytes, Some(0));
        assert!(erased.content_sha256.is_none());
        assert_eq!(
            ContextDependencies::from_metadata(&erased.metadata).unwrap(),
            alice_dep
        );
        assert!(!erased.metadata.to_string().contains(CANARY));
    }
    let erased = raw_metadata(&single, &registry_marked).await;
    assert_eq!(erased.metadata["legacy_tool_output_id"], json!(legacy));
    assert_eq!(erased.metadata["den_tool_output_owner"], owner_locator);
    assert_eq!(raw_metadata(&single, &bobs).await, bobs);
    assert_eq!(raw_metadata(&single, &foreign).await, foreign);
    assert_eq!(
        raw_metadata(&single, &foreign_reference).await,
        foreign_reference
    );
    assert_eq!(raw_metadata(&single, &human_source).await, human_source);
    assert_eq!(payload(&single, &human_source, f.owner).await, before_human);
    let links_after = artifacts::list_artifact_links(
        &single,
        f.bear.as_uuid(),
        "conversation",
        &f.conversation.to_string(),
    )
    .await
    .unwrap();
    for link in &links_before {
        let after = links_after
            .iter()
            .find(|after| after.id == link.id)
            .unwrap();
        assert_eq!(after.artifact_ref, link.artifact_ref);
        assert_eq!(after.target_kind, link.target_kind);
        assert_eq!(after.target_id, link.target_id);
        assert_eq!(after.role, link.role);
        assert_eq!(after.created_at, link.created_at);
        if link.artifact_ref == bobs.artifact_ref
            || link.artifact_ref == foreign_reference.artifact_ref
        {
            assert_eq!(after.metadata, link.metadata);
        } else {
            assert_eq!(after.metadata, tombstone);
        }
    }
    assert!(
        personal_erasure::pending_erasure_cleanups(&store, &binding, 10)
            .await
            .unwrap()
            .is_empty()
    );
    single.close().await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn rolled_back_registry_body_removal_is_retried_before_ledger_acknowledgement(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let published = publish(&f, f.owner).await;
    let dependencies = ContextDependencies::personal_fact(f.bear, published.fact_id);
    let record = artifact(
        &f,
        f.bear,
        f.owner,
        marked(&dependencies, json!({"copy":CANARY})),
        json!({"body":CANARY}),
        marked(&dependencies, json!({"copy":CANARY})),
    )
    .await;
    let (store, binding, receipt) = pending_erasure(&f, published.fact_id).await;
    let ids: Vec<_> = receipt
        .affected_fact_ids
        .iter()
        .map(ToString::to_string)
        .collect();
    let tombstone = receipt_tombstone(f.bear, &receipt);
    let scope = ErasureScope {
        bear_id: f.bear,
        fact_ids: &ids,
        tombstone: &tombstone,
    };
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(f.pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut locked = authority::lock_member(&single, f.bear, f.owner)
        .await
        .unwrap();
    let counts = clean_on(locked.connection(), &scope).await.unwrap();
    assert_eq!(counts.json_payloads, 1);
    drop(locked);
    assert_eq!(raw_metadata(&single, &record).await, record);
    assert_eq!(
        personal_erasure::pending_erasure_cleanups(&store, &binding, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    let inspected = tokio::time::timeout(
        Duration::from_secs(5),
        service::inspect_personal_memory(&single, &f.stores, f.bear, f.owner),
    )
    .await
    .expect("pending registry cleanup must finish on one connection")
    .unwrap();
    assert!(!inspected.erasure_cleanup_pending);
    let erased = raw_metadata(&single, &record).await;
    assert!(erased.title.is_none());
    assert_eq!(erased.metadata, tombstone);
    let mut locked = authority::lock_member(&single, f.bear, f.owner)
        .await
        .unwrap();
    assert_eq!(
        clean_on(locked.connection(), &scope)
            .await
            .unwrap()
            .json_payloads,
        0
    );
    drop(locked);
    single.close().await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn explicit_owner_action_erases_registry_body_copy(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let published = publish(&f, f.owner).await;
    let dependencies = ContextDependencies::personal_fact(f.bear, published.fact_id);
    let record = artifact(
        &f,
        f.bear,
        f.owner,
        marked(&dependencies, json!({"copy":CANARY})),
        json!({"body":CANARY}),
        marked(&dependencies, json!({"copy":CANARY})),
    )
    .await;
    let review = service::inspect_personal_memory(&f.pool, &f.stores, f.bear, f.owner)
        .await
        .unwrap();
    let single = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(f.pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        service::apply_owner_memory_action(
            &single,
            &f.stores,
            f.bear,
            f.owner,
            &review.owner,
            service::OwnerMemoryAction::ErasePreferredNames {
                request_id: Uuid::new_v4(),
            },
        ),
    )
    .await
    .expect("explicit erasure must finish on one connection")
    .unwrap();
    let erased = raw_metadata(&single, &record).await;
    assert_eq!(erased.id, record.id);
    assert!(erased.title.is_none());
    assert_eq!(erased.metadata, marked(&dependencies, json!({})));
    assert!(artifacts::json_content_for_reader(
        &single,
        &ArtifactRef::parse(&record.artifact_ref).unwrap(),
        ArtifactReader::Human(f.owner),
    )
    .await
    .is_err());
    let inspected = service::inspect_personal_memory(&single, &f.stores, f.bear, f.owner)
        .await
        .unwrap();
    assert!(!inspected.erasure_cleanup_pending);
    single.close().await;
}
