use super::*;

#[sqlx::test(migrations = "../../migrations")]
async fn replay_disabled_and_mismatched_sources_fail_before_io(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let source = source(&f);
    let fact = publish_owner(&f, f.owner, ALICE_NAME).await;
    let reference = prepare(&f, source).await.unwrap();
    let protected = dependencies(&f, fact.fact_id);
    let pool = closed_pool().await;
    let directory = std::env::temp_dir().join(format!("personal-replay-unused-{}", Uuid::new_v4()));
    let mut config = Config::test_stub();
    config.bear_sqlite_data_dir = directory.to_string_lossy().into_owned();
    let stores = MemoryStoreManager::new(&config);
    let disabled = PersonalContextMode::DefaultDisabled;
    assert_denied(
        service::authorize_personal_context_replay(
            &pool, &stores, disabled, source, &reference, &protected,
        )
        .await,
    );
    assert_denied(
        service::authorize_personal_context_dependencies(
            &pool, &stores, disabled, source, &reference, &protected,
        )
        .await,
    );
    assert_denied(
        service::revalidate_personal_context_reference(
            &pool, &stores, disabled, source, &reference,
        )
        .await,
    );
    assert_eq!(
        service::authorize_personal_context_replay(
            &pool,
            &stores,
            disabled,
            source,
            &reference,
            &ContextDependencies::default(),
        )
        .await
        .unwrap(),
        Replay
    );
    service::authorize_personal_context_dependencies(
        &pool,
        &stores,
        disabled,
        source,
        &reference,
        &ContextDependencies::default(),
    )
    .await
    .unwrap();
    for changed in [
        PersonalContextSource {
            user_id: f.other,
            ..source
        },
        PersonalContextSource {
            bear_id: Uuid::new_v4().into(),
            ..source
        },
        PersonalContextSource {
            conversation_id: Uuid::new_v4(),
            ..source
        },
        PersonalContextSource {
            origin: TurnExecutionOrigin::BrowserTaskSession,
            ..source
        },
        PersonalContextSource {
            origin: TurnExecutionOrigin::ArmatureConversation(ArmatureAvailability::Connected),
            ..source
        },
        PersonalContextSource {
            origin: TurnExecutionOrigin::AuthorizedWorkRun(ArmatureAvailability::Absent),
            ..source
        },
        PersonalContextSource {
            origin: TurnExecutionOrigin::InternalCuration,
            ..source
        },
        PersonalContextSource {
            origin: TurnExecutionOrigin::InboundObservation,
            ..source
        },
    ] {
        let mode = PersonalContextMode::OwnerApprovedPreferredName;
        for deps in [&protected, &ContextDependencies::default()] {
            assert_denied(
                service::authorize_personal_context_replay(
                    &pool, &stores, mode, changed, &reference, deps,
                )
                .await,
            );
            assert_denied(
                service::authorize_personal_context_dependencies(
                    &pool, &stores, mode, changed, &reference, deps,
                )
                .await,
            );
        }
        assert_denied(
            service::revalidate_personal_context_reference(
                &pool, &stores, mode, changed, &reference,
            )
            .await,
        );
    }
    let foreign = ContextDependencies::personal_fact(Uuid::new_v4().into(), fact.fact_id);
    assert_denied(
        service::authorize_personal_context_replay(
            &pool,
            &stores,
            PersonalContextMode::OwnerApprovedPreferredName,
            source,
            &reference,
            &foreign,
        )
        .await,
    );
    assert!(!directory.exists());
}

#[sqlx::test(migrations = "../../migrations")]
async fn replay_rechecks_current_conversation_and_membership_rights_for_every_guard(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let source = source(&f);
    let fact = publish_owner(&f, f.owner, ALICE_NAME).await;
    let reference = prepare(&f, source).await.unwrap();
    let protected = dependencies(&f, fact.fact_id);
    for (status, owner, hat) in [
        ("archived", Some(f.owner), Some(f.hat)),
        ("active", Some(f.other), Some(f.hat)),
        ("active", Some(f.owner), None),
    ] {
        f.set_conversation_state(status, owner, hat).await;
        assert_denied(replay(&f, source, &reference, &protected).await);
        assert_denied(current_guard(&f, source, &reference, &protected).await);
        assert_denied(reference_guard(&f, source, &reference).await);
    }
    f.set_conversation_state("active", Some(f.owner), Some(f.hat))
        .await;
    current_guard(&f, source, &reference, &protected)
        .await
        .unwrap();
    db::revoke_membership(&f.pool, f.owner.get(), f.bear.as_uuid())
        .await
        .unwrap();
    for deps in [&protected, &ContextDependencies::default()] {
        assert_denied(replay(&f, source, &reference, deps).await);
        assert_denied(current_guard(&f, source, &reference, deps).await);
    }
    assert_denied(reference_guard(&f, source, &reference).await);
}

#[sqlx::test(migrations = "../../migrations")]
async fn retained_reference_generation_aba_never_silently_resolves_replacement(pool: PgPool) {
    use den_memory::identity_reconnection::{
        commit_review, review_reconnection, review_revocation, ReplacementConsent,
    };

    let f = Fixture::new(pool).await;
    let source = source(&f);
    let fact = publish_owner(&f, f.owner, ALICE_NAME).await;
    let old = prepare(&f, source).await.unwrap();
    let protected = dependencies(&f, fact.fact_id);
    let store = f.store().await;
    let binding = f.binding(f.owner).await;
    let revoke = review_revocation(&store, f.other, binding.entity_id())
        .await
        .unwrap();
    commit_review(&store, &revoke, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    assert_denied(reference_guard(&f, source, &old).await);
    assert_denied(replay(&f, source, &old, &protected).await);
    let reconnect = review_reconnection(&store, f.other, binding.entity_id(), f.owner)
        .await
        .unwrap();
    commit_review(&store, &reconnect, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    let fresh_binding = f.binding(f.owner).await;
    assert_eq!(fresh_binding.entity_id(), binding.entity_id());
    assert_eq!(fresh_binding.user_id(), binding.user_id());
    for deps in [&protected, &ContextDependencies::default()] {
        assert_denied(replay(&f, source, &old, deps).await);
        assert_denied(current_guard(&f, source, &old, deps).await);
    }
    assert_denied(reference_guard(&f, source, &old).await);
    let fresh = prepare(&f, source).await.unwrap();
    assert_eq!(fresh.active_fact_id(), Some(fact.fact_id));
    current_guard(&f, source, &fresh, &protected).await.unwrap();
    assert_eq!(
        replay(&f, source, &fresh, &protected).await.unwrap(),
        Replay
    );
    assert_eq!(old.fact_id(), Some(fact.fact_id));
    assert_eq!(format!("{old:?}"), "PersonalContextReference([redacted])");
}
