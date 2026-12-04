use super::*;

#[tokio::test]
async fn output_fence_finishes_or_rolls_back_without_changing_canonical_state() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let empty = lock_personal_fact_dependencies_for_output(&store, &alice, None, &[])
        .await
        .unwrap();
    empty.finish().await.unwrap();
    let source = note(&store).await;
    let fact = publish(&store, &alice, source, "Alice", None).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let before = all_state(&store).await;
    for finish in [true, false] {
        let fence =
            lock_personal_fact_dependencies_for_output(&store, &alice, expected, &[fact.fact_id])
                .await
                .unwrap();
        assert_eq!(format!("{fence:?}"), "PersonalFactOutputFence([redacted])");
        assert_eq!(format!("{fence:#?}"), "PersonalFactOutputFence([redacted])");
        if finish {
            fence.finish().await.unwrap();
        } else {
            drop(fence);
        }
        assert_eq!(all_state(&store).await, before);
    }
}

#[tokio::test]
async fn output_fence_denies_foreign_obsolete_and_stale_reference_dependencies() {
    let store = new_test_store().await;
    let alice = opted_in(&store, ALICE).await;
    let bob = opted_in(&store, BOB).await;
    let source = note(&store).await;
    let first = publish(&store, &alice, source, "First", None).await;
    let old = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    let current = publish(&store, &alice, source, "Corrected", Some(first.fact_id)).await;
    let expected = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    denied(lock_personal_fact_dependencies_for_output(&store, &alice, None, &[]).await);
    denied(lock_personal_fact_dependencies_for_output(&store, &alice, old, &[first.fact_id]).await);
    for ids in [
        vec![first.fact_id],
        vec![first.fact_id, current.fact_id],
        vec![PersonalFactId(Uuid::new_v4())],
    ] {
        denied(lock_personal_fact_dependencies_for_output(&store, &alice, expected, &ids).await);
    }
    denied(
        lock_personal_fact_dependencies_for_output(&store, &bob, None, &[current.fact_id]).await,
    );
    let wrong_bear = BearMemoryStore::new(Uuid::new_v4(), store.pool().clone());
    denied(
        lock_personal_fact_dependencies_for_output(
            &wrong_bear,
            &alice,
            expected,
            &[current.fact_id],
        )
        .await,
    );
    let mut stale = alice.clone();
    stale.authority_generation += 1;
    denied(
        lock_personal_fact_dependencies_for_output(&store, &stale, expected, &[current.fact_id])
            .await,
    );
    retract_preferred_name(&store, &alice, current.fact_id)
        .await
        .unwrap();
    denied(
        lock_personal_fact_dependencies_for_output(&store, &alice, expected, &[current.fact_id])
            .await,
    );
    let retracted = current_preferred_name_version(&store, &alice)
        .await
        .unwrap();
    denied(
        lock_personal_fact_dependencies_for_output(&store, &alice, retracted, &[current.fact_id])
            .await,
    );
}

#[tokio::test]
async fn independent_pool_erasure_waits_until_output_fence_is_finished_or_dropped() {
    use crate::{
        personal_candidates::capture_setting, personal_erasure::erase_preferred_name_memory,
    };
    use std::time::Duration;

    for finish in [true, false] {
        let store = new_test_store().await;
        let alice = opted_in(&store, ALICE).await;
        let source = note(&store).await;
        let fact = publish(&store, &alice, source, "Alice", None).await;
        let expected = current_preferred_name_version(&store, &alice)
            .await
            .unwrap();
        let capture = capture_setting(&store, &alice).await.unwrap();
        let independent = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(store.pool().connect_options().as_ref().clone())
            .await
            .unwrap();
        let other_store = BearMemoryStore::new(store.bear_id(), independent.clone());
        let fence =
            lock_personal_fact_dependencies_for_output(&store, &alice, expected, &[fact.fact_id])
                .await
                .unwrap();
        let erase = erase_preferred_name_memory(
            &other_store,
            &alice,
            Uuid::new_v4(),
            Some(fact.fact_id),
            Some(fact.candidate_id),
            capture.revision,
        );
        tokio::pin!(erase);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut erase)
                .await
                .is_err(),
            "independent SQLite writer must wait for the output fence"
        );
        if finish {
            fence.finish().await.unwrap();
        } else {
            drop(fence);
        }
        tokio::time::timeout(Duration::from_secs(5), &mut erase)
            .await
            .expect("erasure should proceed after output fence release")
            .unwrap();
        denied(
            lock_personal_fact_dependencies_for_output(&store, &alice, expected, &[fact.fact_id])
                .await,
        );
        let erased = current_preferred_name_version(&store, &alice)
            .await
            .unwrap();
        denied(
            lock_personal_fact_dependencies_for_output(&store, &alice, erased, &[fact.fact_id])
                .await,
        );
        independent.close().await;
    }
}

#[test]
fn output_fence_has_no_serde_implementation() {
    trait AmbiguousSerialize<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousSerialize<()> for T {}
    enum ImplementsSerialize {}
    impl<T: ?Sized + serde::Serialize> AmbiguousSerialize<ImplementsSerialize> for T {}
    let _ = <PersonalFactOutputFence as AmbiguousSerialize<_>>::check;

    trait AmbiguousDeserialize<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousDeserialize<()> for T {}
    enum ImplementsDeserialize {}
    impl<T: serde::Deserialize<'static>> AmbiguousDeserialize<ImplementsDeserialize> for T {}
    let _ = <PersonalFactOutputFence as AmbiguousDeserialize<_>>::check;
}
