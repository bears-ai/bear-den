use super::*;
use crate::library::{self, CuratedMemoryGrant};
use den_core::ids::HatId;

#[tokio::test]
async fn protected_note_requires_exact_verified_owner_and_never_enters_generic_or_curated_reads() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let bob = person(&store, BOB).await;
    let source = note(&store).await;
    let fact = publish(&store, &alice, source, NAME, None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let record = append(
        &store,
        &alice,
        expected,
        source,
        &dependencies(&store, fact.fact_id),
    )
    .await
    .unwrap();
    let foreign_store = new_test_store().await;
    let foreign = person(&foreign_store, ALICE).await;
    for access in [
        AccessContext::empty(),
        AccessContext::empty().with_audience([alice.entity_id()]),
        AccessContext::for_authenticated_user(&bob),
        AccessContext::for_authenticated_user(&bob).with_audience([alice.entity_id()]),
        AccessContext::for_authenticated_user(&foreign),
    ] {
        assert!(!crate::record_visible(&store, &record.memory_id, &access)
            .await
            .unwrap());
        assert!(read(&store, source, &record, &access).await.is_empty());
    }
    let path = record.logical_path.as_deref().unwrap();
    assert!(crate::fetch_record_by_id(&store, &record.memory_id)
        .await
        .unwrap()
        .is_none());
    assert!(
        crate::list_record_history_for_logical_path(&store, path, 100)
            .await
            .unwrap()
            .is_empty()
    );
    for role in ["pair", "work", "curate"] {
        assert!(
            crate::fetch_records_min(&store, std::slice::from_ref(&record.memory_id), role)
                .await
                .unwrap()
                .is_empty()
        );
        let hits = crate::tools::sqlite_memory_search(&store, role, NAME, 100)
            .await
            .unwrap();
        assert!(hits["hits"].as_array().unwrap().is_empty());
    }
    let hat = HatId::new(Uuid::new_v4());
    let grant = CuratedMemoryGrant::new(vec![hat]);
    for path in [
        LogicalMemoryPath::hat(hat, "derived"),
        LogicalMemoryPath::shared_core("derived"),
    ] {
        // Existing fixture mutation proves the declaration, not just source scope, is protective.
        fixtures::alter_record(
            &store,
            &record.memory_id,
            &path,
            "normal",
            &record.metadata_json.to_string(),
            None,
        )
        .await;
        assert!(crate::list_generic_indexable_heads(&store)
            .await
            .unwrap()
            .is_empty());
        assert!(library::recent(&store, &grant, 100)
            .await
            .unwrap()
            .is_empty());
        assert!(library::search(&store, &grant, NAME, 100)
            .await
            .unwrap()
            .is_empty());
        assert!(crate::fetch_record_by_id(&store, &record.memory_id)
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn unmarked_source_hat_core_and_role_records_keep_their_existing_visibility() {
    let store = new_test_store().await;
    let hat = HatId::new(Uuid::new_v4());
    let grant = CuratedMemoryGrant::new(vec![hat]);
    for path in [
        LogicalMemoryPath::shared_core("ordinary"),
        LogicalMemoryPath::hat(hat, "ordinary"),
        LogicalMemoryPath::profile_local("pair", "ordinary"),
        LogicalMemoryPath::source_local(MemorySource::Conversation(Uuid::new_v4()), "ordinary"),
    ] {
        let record = store
            .append_record(&path, "note", "pair", None, NAME, &json!({}), "normal")
            .await
            .unwrap();
        assert!(
            crate::record_visible(&store, &record.memory_id, &AccessContext::empty())
                .await
                .unwrap()
        );
        assert!(crate::fetch_record_by_id(&store, &record.memory_id)
            .await
            .unwrap()
            .is_some());
    }
    assert_eq!(library::recent(&store, &grant, 100).await.unwrap().len(), 2);
    assert_eq!(
        crate::list_generic_indexable_heads(&store)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn empty_or_malformed_declarations_remain_protected_in_every_scope() {
    let store = new_test_store().await;
    let alice = person(&store, ALICE).await;
    let hat = HatId::new(Uuid::new_v4());
    let grant = CuratedMemoryGrant::new(vec![hat]);
    let mut empty = Value::Null;
    ContextDependencies::default()
        .attach_to_metadata(&mut empty)
        .unwrap();
    for metadata in [
        empty,
        json!({"den_context_dependencies": null}),
        json!({"den_context_dependencies": {"version": 2, "personal_facts": []}}),
    ] {
        for path in [
            LogicalMemoryPath::shared_core("declared"),
            LogicalMemoryPath::hat(hat, "declared"),
            LogicalMemoryPath::profile_local("pair", "declared"),
            LogicalMemoryPath::source_local(MemorySource::Conversation(Uuid::new_v4()), "declared"),
        ] {
            let record = store
                .append_record(&path, "note", "pair", None, NAME, &metadata, "normal")
                .await
                .unwrap();
            assert!(crate::fetch_record_by_id(&store, &record.memory_id)
                .await
                .unwrap()
                .is_none());
            assert!(
                !crate::record_visible(&store, &record.memory_id, &AccessContext::empty())
                    .await
                    .unwrap()
            );
            assert!(!crate::record_visible(
                &store,
                &record.memory_id,
                &AccessContext::for_authenticated_user(&alice)
            )
            .await
            .unwrap());
            assert!(crate::list_generic_indexable_heads(&store)
                .await
                .unwrap()
                .is_empty());
            assert!(library::recent(&store, &grant, 100)
                .await
                .unwrap()
                .is_empty());
        }
    }
}

#[tokio::test]
async fn correction_and_retraction_hide_prior_derived_versions_even_from_the_owner() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let source = note(&store).await;
    let first = publish(&store, &alice, source, NAME, None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let original = append(
        &store,
        &alice,
        expected,
        source,
        &dependencies(&store, first.fact_id),
    )
    .await
    .unwrap();
    let access = AccessContext::for_authenticated_user(&alice);
    assert_eq!(read(&store, source, &original, &access).await.len(), 1);
    let corrected = publish(&store, &alice, source, "Corrected", Some(first.fact_id)).await;
    assert!(read(&store, source, &original, &access).await.is_empty());
    assert!(!crate::record_visible(&store, &original.memory_id, &access)
        .await
        .unwrap());
    let current = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let latest = append(
        &store,
        &alice,
        current,
        source,
        &dependencies(&store, corrected.fact_id),
    )
    .await
    .unwrap();
    assert_eq!(read(&store, source, &latest, &access).await.len(), 1);
    retract_preferred_name(&store, &alice, corrected.fact_id)
        .await
        .unwrap();
    assert!(read(&store, source, &latest, &access).await.is_empty());
}

#[tokio::test]
async fn retained_access_binding_never_revives_after_same_person_generation_aba() {
    use crate::identity_reconnection::{commit_review, review_revocation, ReplacementConsent};
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let source = note(&store).await;
    let fact = publish(&store, &alice, source, NAME, None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let record = append(
        &store,
        &alice,
        expected,
        source,
        &dependencies(&store, fact.fact_id),
    )
    .await
    .unwrap();
    let access = AccessContext::for_authenticated_user(&alice);
    let review = review_revocation(&store, UserId::new(99), alice.entity_id())
        .await
        .unwrap();
    commit_review(&store, &review, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    assert!(read(&store, source, &record, &access).await.is_empty());
    let current = reconnect(&store, &alice).await;
    assert_eq!(current.entity_id(), alice.entity_id());
    assert!(read(&store, source, &record, &access).await.is_empty());
    assert_eq!(
        read(
            &store,
            source,
            &record,
            &AccessContext::for_authenticated_user(&current)
        )
        .await
        .len(),
        1
    );
}
