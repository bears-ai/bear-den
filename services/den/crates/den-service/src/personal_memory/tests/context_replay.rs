use super::*;
use den_core::context_dependencies::ContextDependencies;
use service::PersonalReplayDisposition::{self, OmitObsolete, Replay};

#[path = "context_replay_guards.rs"]
mod guards;

fn dependencies(f: &Fixture, fact: PersonalFactId) -> ContextDependencies {
    (f.bear, fact).into()
}

async fn replay(
    f: &Fixture,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
    dependencies: &ContextDependencies,
) -> Result<PersonalReplayDisposition, DenError> {
    service::authorize_personal_context_replay(
        &f.pool,
        &f.stores,
        PersonalContextMode::OwnerApprovedPreferredName,
        source,
        reference,
        dependencies,
    )
    .await
}

async fn current_guard(
    f: &Fixture,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
    dependencies: &ContextDependencies,
) -> Result<(), DenError> {
    service::authorize_personal_context_dependencies(
        &f.pool,
        &f.stores,
        PersonalContextMode::OwnerApprovedPreferredName,
        source,
        reference,
        dependencies,
    )
    .await
}

async fn reference_guard(
    f: &Fixture,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
) -> Result<(), DenError> {
    service::revalidate_personal_context_reference(
        &f.pool,
        &f.stores,
        PersonalContextMode::OwnerApprovedPreferredName,
        source,
        reference,
    )
    .await
}

async fn publish_owner(f: &Fixture, user: UserId, value: &str) -> PublicationReceipt {
    f.enable(user).await;
    let candidate = service::stage_owner_preferred_name(
        &f.pool,
        &f.stores,
        f.bear,
        user,
        Uuid::new_v4(),
        service::PreferredName::new(value).unwrap(),
    )
    .await
    .unwrap();
    service::publish_preferred_name(&f.pool, &f.stores, f.bear, user, candidate.id(), None)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn replay_and_current_guard_admit_only_current_owned_dependencies(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let original = source(&f);
    let empty = prepare(&f, original).await.unwrap();
    assert_eq!(empty.fact_id(), None);
    assert_eq!(empty.active_fact_id(), None);
    reference_guard(&f, original, &empty).await.unwrap();
    let unrestricted = ContextDependencies::default();
    assert_eq!(
        replay(&f, original, &empty, &unrestricted).await.unwrap(),
        Replay
    );
    current_guard(&f, original, &empty, &unrestricted)
        .await
        .unwrap();
    assert_denied(revalidate(&f, original, &empty).await);

    let alice = publish_owner(&f, f.owner, ALICE_NAME).await;
    assert_denied(replay(&f, original, &empty, &unrestricted).await);
    assert_denied(reference_guard(&f, original, &empty).await);
    let fresh_source = PersonalContextSource {
        conversation_id: conversation(&f.pool, f.bear, Some(f.owner), Some(f.hat)).await,
        origin: TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
        ..original
    };
    let reference = prepare(&f, fresh_source).await.unwrap();
    assert_eq!(reference.active_fact_id(), Some(alice.fact_id));
    let protected = dependencies(&f, alice.fact_id);
    assert_eq!(
        replay(&f, fresh_source, &reference, &protected)
            .await
            .unwrap(),
        Replay
    );
    current_guard(&f, fresh_source, &reference, &protected)
        .await
        .unwrap();
    revalidate(&f, fresh_source, &reference).await.unwrap();
    assert!(render(&f, fresh_source, &reference)
        .await
        .unwrap()
        .unwrap()
        .as_str()
        .contains(ALICE_NAME));

    let bob = publish_owner(&f, f.other, BOB_NAME).await;
    for denied_dependencies in [
        dependencies(&f, bob.fact_id),
        dependencies(&f, PersonalFactId(Uuid::new_v4())),
        ContextDependencies::personal_fact(Uuid::new_v4().into(), alice.fact_id),
    ] {
        assert_denied(replay(&f, fresh_source, &reference, &denied_dependencies).await);
        assert_denied(current_guard(&f, fresh_source, &reference, &denied_dependencies).await);
    }
    let bob_source = PersonalContextSource {
        user_id: f.other,
        conversation_id: conversation(&f.pool, f.bear, Some(f.other), Some(f.hat)).await,
        ..original
    };
    let bob_reference = prepare(&f, bob_source).await.unwrap();
    assert_denied(replay(&f, bob_source, &bob_reference, &protected).await);
    assert_eq!(
        replay(
            &f,
            bob_source,
            &bob_reference,
            &dependencies(&f, bob.fact_id)
        )
        .await
        .unwrap(),
        Replay
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn correction_and_retraction_omit_whole_owned_history_but_never_authorize_foreign_union(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    f.enable(f.owner).await;
    let source = source(&f);
    let alice = publish_name(&f, source, f.source, ALICE_NAME, None).await;
    let first = prepare(&f, source).await.unwrap();
    let old_deps = dependencies(&f, alice.fact_id);
    let corrected = publish_name(&f, source, f.source, "Corrected", Some(alice.fact_id)).await;
    assert_denied(replay(&f, source, &first, &old_deps).await);
    assert_denied(reference_guard(&f, source, &first).await);
    let second = prepare(&f, source).await.unwrap();
    assert_eq!(
        replay(&f, source, &second, &old_deps).await.unwrap(),
        OmitObsolete
    );
    assert_denied(current_guard(&f, source, &second, &old_deps).await);
    let mut mixed = old_deps.clone();
    mixed.union_from(&dependencies(&f, corrected.fact_id));
    assert_eq!(
        replay(&f, source, &second, &mixed).await.unwrap(),
        OmitObsolete
    );
    let bob = publish_owner(&f, f.other, BOB_NAME).await;
    for foreign in [
        dependencies(&f, bob.fact_id),
        dependencies(&f, PersonalFactId(Uuid::new_v4())),
        ContextDependencies::personal_fact(Uuid::new_v4().into(), alice.fact_id),
    ] {
        let mut union = mixed.clone();
        union.union_from(&foreign);
        assert_denied(replay(&f, source, &second, &union).await);
        assert_denied(current_guard(&f, source, &second, &union).await);
    }
    service::retract_preferred_name(&f.pool, &f.stores, f.bear, f.owner, corrected.fact_id)
        .await
        .unwrap();
    assert_denied(replay(&f, source, &second, &mixed).await);
    let inactive = prepare(&f, source).await.unwrap();
    assert_eq!(inactive.fact_id(), Some(corrected.fact_id));
    assert_eq!(inactive.active_fact_id(), None);
    reference_guard(&f, source, &inactive).await.unwrap();
    assert_denied(revalidate(&f, source, &inactive).await);
    assert_eq!(
        replay(&f, source, &inactive, &mixed).await.unwrap(),
        OmitObsolete
    );
    assert_denied(current_guard(&f, source, &inactive, &mixed).await);
    assert!(render(&f, source, &inactive).await.unwrap().is_none());
    assert_eq!(
        replay(&f, source, &inactive, &ContextDependencies::default())
            .await
            .unwrap(),
        Replay
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn erased_owned_dependencies_are_obsolete_not_unknown_and_cannot_revive_after_new_publication(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let source = source(&f);
    let fact = publish_owner(&f, f.owner, ALICE_NAME).await;
    let protected = dependencies(&f, fact.fact_id);
    let before = prepare(&f, source).await.unwrap();
    let inspection = service::inspect_personal_memory(&f.pool, &f.stores, f.bear, f.owner)
        .await
        .unwrap();
    service::apply_owner_memory_action(
        &f.pool,
        &f.stores,
        f.bear,
        f.owner,
        &inspection.owner,
        service::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    )
    .await
    .unwrap();
    assert_denied(replay(&f, source, &before, &protected).await);
    let erased = prepare(&f, source).await.unwrap();
    assert_eq!(erased.fact_id(), Some(fact.fact_id));
    assert_eq!(erased.active_fact_id(), None);
    assert!(render(&f, source, &erased).await.unwrap().is_none());
    reference_guard(&f, source, &erased).await.unwrap();
    assert_eq!(
        replay(&f, source, &erased, &protected).await.unwrap(),
        OmitObsolete
    );
    assert_denied(current_guard(&f, source, &erased, &protected).await);
    f.enable(f.owner).await;
    let new = publish_name(
        &f,
        source,
        f.source,
        "New after erasure",
        Some(fact.fact_id),
    )
    .await;
    assert_denied(reference_guard(&f, source, &erased).await);
    let reference = prepare(&f, source).await.unwrap();
    assert_eq!(reference.active_fact_id(), Some(new.fact_id));
    assert_eq!(
        replay(&f, source, &reference, &protected).await.unwrap(),
        OmitObsolete
    );
    current_guard(&f, source, &reference, &dependencies(&f, new.fact_id))
        .await
        .unwrap();
}
