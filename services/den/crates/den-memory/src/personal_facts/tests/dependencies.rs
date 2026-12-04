use super::*;
use PersonalFactClassification::{CurrentOwned, InactiveOwned, NotOwned};

#[tokio::test]
async fn classification_is_owner_qualified_and_does_not_change_state() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let bob = opted_in(&store, BOB).await;
    let source = note(&store).await;
    let fact = publish(&store, &alice, source, "Alice", None).await;
    let head = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let missing = PersonalFactId(Uuid::new_v4());
    let before = all_state(&store).await;
    assert_eq!(
        classify_personal_fact_dependencies(&store, &alice, head, &[fact.fact_id, missing])
            .await
            .unwrap(),
        vec![CurrentOwned, NotOwned],
    );
    assert_eq!(
        classify_personal_fact_dependencies(&store, &bob, None, &[fact.fact_id])
            .await
            .unwrap(),
        vec![NotOwned],
    );
    let other_store = new_test_store().await;
    let foreign = person(&other_store, ALICE).await;
    assert_eq!(
        classify_personal_fact_dependencies(&other_store, &foreign, None, &[fact.fact_id])
            .await
            .unwrap(),
        vec![NotOwned],
    );
    denied(classify_personal_fact_dependencies(&store, &foreign, head, &[]).await);
    let wrong_bear = BearMemoryStore::new(Uuid::new_v4(), store.pool().clone());
    denied(classify_personal_fact_dependencies(&wrong_bear, &alice, head, &[]).await);
    assert_eq!(all_state(&store).await, before);
}

#[tokio::test]
async fn correction_and_retraction_require_exact_head_and_classify_old_owned_ids_inactive() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let source = note(&store).await;
    assert!(
        classify_personal_fact_dependencies(&store, &alice, None, &[])
            .await
            .unwrap()
            .is_empty()
    );
    let first = publish(&store, &alice, source, "First", None).await;
    let prior = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    denied(classify_personal_fact_dependencies(&store, &alice, None, &[]).await);
    let second = publish(&store, &alice, source, "Corrected", Some(first.fact_id)).await;
    denied(classify_personal_fact_dependencies(&store, &alice, prior, &[first.fact_id]).await);
    let active = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    assert_eq!(
        classify_personal_fact_dependencies(
            &store,
            &alice,
            active,
            &[first.fact_id, second.fact_id]
        )
        .await
        .unwrap(),
        vec![InactiveOwned, CurrentOwned],
    );
    retract_preferred_name(&store, &alice, second.fact_id)
        .await
        .unwrap();
    denied(classify_personal_fact_dependencies(&store, &alice, active, &[]).await);
    let retracted = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    assert_eq!(
        classify_personal_fact_dependencies(
            &store,
            &alice,
            retracted,
            &[first.fact_id, second.fact_id]
        )
        .await
        .unwrap(),
        vec![InactiveOwned, InactiveOwned],
    );
}

#[tokio::test]
async fn suppressed_head_never_grants_current_reuse_or_falls_back() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let source = note(&store).await;
    let first = publish(&store, &alice, source, "First", None).await;
    let current = publish(&store, &alice, source, "Current", Some(first.fact_id)).await;
    let active = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    fixtures::lose_all_acl(&store, &current.fact_id.to_string()).await;
    denied(classify_personal_fact_dependencies(&store, &alice, active, &[current.fact_id]).await);
    let suppressed = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    assert_eq!(suppressed.unwrap().state, PersonalFactState::Suppressed);
    assert_eq!(
        classify_personal_fact_dependencies(
            &store,
            &alice,
            suppressed,
            &[first.fact_id, current.fact_id]
        )
        .await
        .unwrap(),
        vec![InactiveOwned, InactiveOwned],
    );
}

#[tokio::test]
async fn classification_never_resolves_a_stale_binding_even_after_same_person_generation_aba() {
    use crate::identity_reconnection::{commit_review, review_revocation, ReplacementConsent};

    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let source = note(&store).await;
    let fact = publish(&store, &alice, source, "Alice", None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let review = review_revocation(&store, UserId::new(99), alice.entity_id())
        .await
        .unwrap();
    commit_review(&store, &review, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    denied(classify_personal_fact_dependencies(&store, &alice, expected, &[]).await);
    let fresh = reconnect(&store, &alice).await;
    assert_eq!(fresh.entity_id(), alice.entity_id());
    assert_eq!(fresh.user_id(), alice.user_id());
    assert!(fresh.authority_generation > alice.authority_generation);
    denied(classify_personal_fact_dependencies(&store, &alice, expected, &[fact.fact_id]).await);
    assert_eq!(
        classify_personal_fact_dependencies(&store, &fresh, expected, &[fact.fact_id])
            .await
            .unwrap(),
        vec![CurrentOwned],
    );
}
