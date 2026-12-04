use super::*;
use crate::{
    personal_candidates::capture_setting, personal_erasure::erase_preferred_name_memory,
    test_support::canonical_record_contents_match,
};

#[tokio::test]
async fn erasure_clears_all_derived_versions_and_sensitive_metadata_without_name_scanning() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let bob = opted_in(&store, BOB).await;
    let source = note(&store).await;
    let first = publish(&store, &alice, source, NAME, None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let prior = append(
        &store,
        &alice,
        expected,
        source,
        &dependencies(&store, first.fact_id),
    )
    .await
    .unwrap();
    let second = publish(&store, &alice, source, "Corrected", Some(first.fact_id)).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let current = append(
        &store,
        &alice,
        expected,
        source,
        &dependencies(&store, second.fact_id),
    )
    .await
    .unwrap();
    // Archived versions and records in a different scope still require erasure.
    let archived_path = LogicalMemoryPath::shared_core("derived-archived");
    fixtures::alter_record(
        &store,
        &prior.memory_id,
        &archived_path,
        "normal",
        &prior.metadata_json.to_string(),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;
    let bob_source = note(&store).await;
    let bob_fact = publish(&store, &bob, bob_source, "Bob", None).await;
    let bob_expected = current_preferred_name_version(&store, &bob).await.unwrap();
    let bob_note = append(
        &store,
        &bob,
        bob_expected,
        bob_source,
        &dependencies(&store, bob_fact.fact_id),
    )
    .await
    .unwrap();
    let unrelated = store
        .append_record(
            &LogicalMemoryPath::shared_core("unrelated"),
            "note",
            "curate",
            None,
            NAME,
            &json!({"title": PRIVATE_METADATA}),
            "normal",
        )
        .await
        .unwrap();
    let mut union = dependencies(&store, first.fact_id);
    union.union_from(&dependencies(&store, bob_fact.fact_id));
    let mut mixed_meta = json!({"title": PRIVATE_METADATA});
    union.attach_to_metadata(&mut mixed_meta).unwrap();
    let mixed = store
        .append_record(
            &LogicalMemoryPath::profile_local("pair", "mixed-derived"),
            "note",
            "pair",
            None,
            NAME,
            &mixed_meta,
            "normal",
        )
        .await
        .unwrap();
    let capture = capture_setting(&store, &alice).await.unwrap();
    let request_id = Uuid::new_v4();
    let receipt = erase_preferred_name_memory(
        &store,
        &alice,
        request_id,
        Some(second.fact_id),
        Some(second.candidate_id),
        capture.revision,
    )
    .await
    .unwrap();
    assert_eq!(
        receipt.affected_fact_ids,
        vec![first.fact_id, second.fact_id]
    );
    assert!(canonical_record_contents_match(
        &store,
        &[
            (&prior.memory_id, ""),
            (&current.memory_id, ""),
            (&mixed.memory_id, ""),
            (&bob_note.memory_id, &bob_note.content_text),
            (&unrelated.memory_id, NAME),
        ]
    )
    .await
    .unwrap());
    let after = generic_snapshot(&store).await;
    for record in [&prior, &current, &mixed] {
        let stored = row(&after.0, "records", &record.memory_id);
        assert_eq!(stored[12], "");
        let metadata: Value = serde_json::from_str(stored[13].as_str().unwrap()).unwrap();
        assert_eq!(metadata.as_object().unwrap().len(), 1);
        assert_eq!(
            ContextDependencies::from_metadata(&metadata).unwrap(),
            ContextDependencies::from_metadata(&record.metadata_json).unwrap()
        );
        assert!(!metadata.to_string().contains(PRIVATE_METADATA));
        assert!(!metadata.to_string().contains(NAME));
        assert!(!crate::record_visible(
            &store,
            &record.memory_id,
            &AccessContext::for_authenticated_user(&alice)
        )
        .await
        .unwrap());
    }
    assert_eq!(
        read(
            &store,
            bob_source,
            &bob_note,
            &AccessContext::for_authenticated_user(&bob)
        )
        .await
        .len(),
        1
    );
    // Original source evidence is retained under its separate lifecycle.
    assert!(canonical_record_contents_match(
        &store,
        &[(
            &source.memory.to_string(),
            "Canonical source, not an identity grant or a copy of the preferred name."
        ),]
    )
    .await
    .unwrap());

    // A replayed erasure request must not erase a later publication's derived output.
    set_capture_enabled(&store, &alice, true).await.unwrap();
    let new_source = note(&store).await;
    let replacement = publish(&store, &alice, new_source, "New", Some(second.fact_id)).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let later = append(
        &store,
        &alice,
        expected,
        new_source,
        &dependencies(&store, replacement.fact_id),
    )
    .await
    .unwrap();
    assert_eq!(
        erase_preferred_name_memory(
            &store,
            &alice,
            request_id,
            Some(second.fact_id),
            Some(second.candidate_id),
            capture.revision,
        )
        .await
        .unwrap(),
        receipt
    );
    assert!(
        canonical_record_contents_match(&store, &[(&later.memory_id, &later.content_text)])
            .await
            .unwrap()
    );
    assert_eq!(
        read(
            &store,
            new_source,
            &later,
            &AccessContext::for_authenticated_user(&alice)
        )
        .await
        .len(),
        1
    );
}
