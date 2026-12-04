use super::*;
use den_core::context_dependencies::ContextDependencies;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug)]
enum Check {
    Prepare,
    Render,
    Revalidate,
    ForeignDependency,
    StaleHead,
    ArchivedSource,
    RevokedMembership,
}

#[sqlx::test(migrations = "../../migrations")]
async fn context_reads_finish_pg_transactions_before_return_even_when_pool_cleanup_is_paused(
    pool: PgPool,
) {
    let fixture = Fixture::new(pool).await;
    fixture.enable(fixture.owner).await;
    let source = source(&fixture);
    publish_name(&fixture, source, fixture.source, ALICE_NAME, None).await;
    let reference = prepare(&fixture, source).await.unwrap();
    let enabled = PersonalContextMode::OwnerApprovedPreferredName;

    for check in [
        Check::Prepare,
        Check::Render,
        Check::Revalidate,
        Check::ForeignDependency,
        Check::StaleHead,
        Check::ArchivedSource,
        Check::RevokedMembership,
    ] {
        if matches!(check, Check::ArchivedSource) {
            fixture
                .set_conversation_state("archived", Some(fixture.owner), Some(fixture.hat))
                .await;
        }
        if matches!(check, Check::RevokedMembership) {
            db::revoke_membership(&fixture.pool, fixture.owner.get(), fixture.bear.as_uuid())
                .await
                .unwrap();
        }
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let armed = Arc::new(AtomicBool::new(true));
        let held_pool = PgPoolOptions::new()
            .max_connections(1)
            .after_release({
                let entered = entered.clone();
                let release = release.clone();
                move |_connection, _metadata| {
                    let entered = entered.clone();
                    let release = release.clone();
                    let pause = armed.swap(false, Ordering::SeqCst);
                    Box::pin(async move {
                        if pause {
                            entered.notify_one();
                            release.notified().await;
                        }
                        Ok(true)
                    })
                }
            })
            .connect_lazy_with((*fixture.pool.connect_options()).clone());
        let outcome = match check {
            Check::Prepare | Check::ArchivedSource | Check::RevokedMembership => {
                service::prepare_personal_context(&held_pool, &fixture.stores, enabled, source)
                    .await
                    .map(|_| ())
            }
            Check::Render => service::render_personal_context(
                &held_pool,
                &fixture.stores,
                enabled,
                source,
                &reference,
            )
            .await
            .map(|_| ()),
            Check::Revalidate => {
                service::revalidate_personal_context(
                    &held_pool,
                    &fixture.stores,
                    enabled,
                    source,
                    &reference,
                )
                .await
            }
            Check::ForeignDependency => {
                let unknown = ContextDependencies::personal_fact(
                    fixture.bear,
                    PersonalFactId(Uuid::new_v4()),
                );
                service::authorize_personal_context_replay(
                    &held_pool,
                    &fixture.stores,
                    enabled,
                    source,
                    &reference,
                    &unknown,
                )
                .await
                .map(|_| ())
            }
            Check::StaleHead => {
                let mut stale = reference.clone();
                stale.expected = None;
                service::revalidate_personal_context_reference(
                    &held_pool,
                    &fixture.stores,
                    enabled,
                    source,
                    &stale,
                )
                .await
            }
        };
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .expect("pool return must be paused before probing the independent connection");
        // SQLx runs after_release BEFORE flushing a Drop-queued rollback. A successful
        // independent Bear fence therefore proves COMMIT/ROLLBACK was explicitly awaited.
        let probe = tokio::time::timeout(
            Duration::from_secs(1),
            service::authority::lock_member(&fixture.pool, fixture.bear, fixture.owner),
        )
        .await;
        release.notify_one(); // Always unblock cleanup, including before a regression panic.
        held_pool.close().await;
        if matches!(check, Check::RevokedMembership) {
            // The probe still acquires the Bear fence before rejecting missing membership.
            assert_denied(probe.expect("revoked-membership denial must release the Bear fence"));
        } else {
            probe
                .expect("context read returned while its PG transaction still held locks")
                .unwrap()
                .commit()
                .await
                .unwrap();
        }
        match check {
            Check::Prepare | Check::Render | Check::Revalidate => outcome.unwrap(),
            Check::ForeignDependency
            | Check::StaleHead
            | Check::ArchivedSource
            | Check::RevokedMembership => assert_denied(outcome),
        }
    }
}
