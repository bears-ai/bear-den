use super::*;
use den_memory::{
    identity_reconnection::{commit_review, review_reconnection, ReplacementConsent},
    personal_candidates::capture_enabled,
    quarantine_imported_authenticated_users, resolve_authenticated_user_entity,
};

#[sqlx::test(migrations = "../../migrations")]
async fn native_recall_accepts_reconnected_import_state_with_capture_false_but_never_revives_old_refs(
    pool: PgPool,
) {
    let (source, _, _) = fixture(&pool).await;
    let provider = ProviderMock::new();
    let runtime = TestRuntime::new(&pool, &source, &provider).await;
    let fact = runtime
        .publish(&pool, &source, "ReconnectedNameSentinel", None)
        .await;
    let old = runtime.build(&pool, &source).await;
    let mut lazy_old = runtime.stream(&pool, &old).await;
    let user = source.user_id.unwrap().into();
    let store = runtime.stores.store_for_bear(source.bear_id).await.unwrap();
    let binding = resolve_authenticated_user_entity(&store, user)
        .await
        .unwrap();
    // Exercise the real import-quarantine/reconnection boundary, not a capture=false SQL patch.
    // Full bundle HTTP portability is owned by the web/package acceptance suites.
    quarantine_imported_authenticated_users(&store)
        .await
        .unwrap();
    let admin = den_http::user::db::create_user(
        &pool,
        "recall-admin@example.test",
        "recalladmin",
        "Admin",
        "unused",
    )
    .await
    .unwrap();
    db::grant_membership(&pool, admin, source.bear_id, Some(db::BEAR_ROLE_ADMIN))
        .await
        .unwrap();
    let review = review_reconnection(&store, admin.into(), binding.entity_id(), user)
        .await
        .unwrap();
    commit_review(&store, &review, ReplacementConsent::NoReplacement)
        .await
        .unwrap();
    let reconnected = resolve_authenticated_user_entity(&store, user)
        .await
        .unwrap();
    assert_eq!(binding.entity_id(), reconnected.entity_id());
    assert!(!capture_enabled(&store, &reconnected).await.unwrap());
    let mut rejected = false;
    while let Some(event) = lazy_old.next().await {
        if matches!(event, Err(DenError::Authorization(_))) {
            rejected = true;
            break;
        }
    }
    assert!(rejected);
    assert!(provider.bodies().is_empty());
    let fresh = runtime.build(&pool, &source).await;
    assert_eq!(
        fresh.context_dependencies,
        ContextDependencies::personal_fact(source.bear_id.into(), fact)
    );
    runtime.send(&pool, &fresh).await;
    assert!(provider.bodies()[0]
        .to_string()
        .contains("ReconnectedNameSentinel"));
    assert_no_cached_name(&fresh, "ReconnectedNameSentinel");
    SESSION_STORE.remove(&old.session_key);
    SESSION_STORE.remove(&fresh.session_key);
}
