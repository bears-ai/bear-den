use super::support::{bear, current, edit, page, provenance, replica, user};
use crate::cabinet::collab::{self, CheckpointOutcome};
use den_cabinet::CabinetError;
use sqlx::PgPool;

#[sqlx::test(migrations = "../../migrations")]
async fn opening_seeds_once_and_never_rewrites_history(pool: PgPool) {
    let alice = user(&pool).await;
    let (reference, first) = page(&pool, &alice, "# Title\n\nLegacy   spacing here.\n").await;

    let (doc_a, opened_a) = replica(&pool, &alice, &reference).await;
    let (_, opened_b) = replica(&pool, &alice, &reference).await;
    assert_eq!(opened_a.snapshot, opened_b.snapshot, "seeded exactly once");
    assert!(opened_a.can_write);
    assert_eq!(opened_a.epoch, 1);
    assert_eq!(opened_a.schema_version, collab::SCHEMA_VERSION);
    assert!(doc_a.render().markdown.contains("Legacy"));

    // Opening a page, even twice, derives no version.
    assert_eq!(
        collab::checkpoint_idle(&pool, &reference).await.unwrap(),
        CheckpointOutcome::Unchanged
    );
    let (version, revision, _) = current(&pool, &alice, &reference).await;
    assert_eq!((version, revision), (first, 1));
}

#[sqlx::test(migrations = "../../migrations")]
async fn live_edits_become_derived_versions_with_their_log_position(pool: PgPool) {
    let alice = user(&pool).await;
    let bob = user(&pool).await;
    let (reference, first) = page(&pool, &alice, "one\n").await;
    let (alice_doc, opened) = replica(&pool, &alice, &reference).await;
    let (bob_doc, _) = replica(&pool, &bob, &reference).await;

    // Two people edit concurrently; the server only ever sees opaque updates.
    let alice_update = edit(&alice_doc, "one\n\nfrom alice\n");
    let bob_update = edit(&bob_doc, "one\n\nfrom bob\n");
    let p1 = collab::append_update(&pool, &alice, &reference, opened.epoch, &alice_update)
        .await
        .unwrap();
    let p2 = collab::append_update(&pool, &bob, &reference, opened.epoch, &bob_update)
        .await
        .unwrap();
    assert!(p2 > p1, "log positions follow commit order");

    let CheckpointOutcome::Created(version) =
        collab::checkpoint_idle(&pool, &reference).await.unwrap()
    else {
        panic!("edits must produce a version");
    };
    let (current_ref, revision, content) = current(&pool, &alice, &reference).await;
    assert_eq!((current_ref, revision), (version.clone(), 2));
    assert!(
        content.contains("from alice") && content.contains("from bob"),
        "{content}"
    );
    // Authorship is the person whose update came last.
    assert_eq!(
        provenance(&pool, &version).await,
        ("collab_checkpoint".to_string(), Some(p2))
    );
    let base = sqlx::query_scalar!(
        "SELECT base_version_ref FROM cabinet_item_versions WHERE version_ref = $1",
        version.as_str()
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(base.as_deref(), Some(first.as_str()));

    // Nothing new: no empty revision, however often the timer fires.
    for _ in 0..3 {
        assert_eq!(
            collab::checkpoint_idle(&pool, &reference).await.unwrap(),
            CheckpointOutcome::Unchanged
        );
    }
    assert_eq!(current(&pool, &alice, &reference).await.1, 2);
}

#[sqlx::test(migrations = "../../migrations")]
async fn explicit_save_needs_write_authority_and_bears_cannot_collaborate(pool: PgPool) {
    let alice = user(&pool).await;
    let bear = bear(&pool).await;
    let (reference, _) = page(&pool, &alice, "x\n").await;
    let (doc, opened) = replica(&pool, &alice, &reference).await;
    let update = edit(&doc, "x\n\ny\n");

    assert!(matches!(
        collab::open(&pool, &bear, &reference).await,
        Err(CabinetError::NotAuthorized)
    ));
    assert!(matches!(
        collab::append_update(&pool, &bear, &reference, opened.epoch, &update).await,
        Err(CabinetError::NotAuthorized)
    ));
    collab::append_update(&pool, &alice, &reference, opened.epoch, &update)
        .await
        .unwrap();
    assert!(matches!(
        collab::checkpoint(&pool, &alice, &reference).await.unwrap(),
        CheckpointOutcome::Created(_)
    ));
}

#[sqlx::test(migrations = "../../migrations")]
async fn garbage_oversize_and_stale_epochs_are_refused(pool: PgPool) {
    let alice = user(&pool).await;
    let (reference, _) = page(&pool, &alice, "x\n").await;
    let (doc, opened) = replica(&pool, &alice, &reference).await;
    let good = edit(&doc, "x\n\nmore\n");

    for bad in [
        vec![],
        vec![0xff, 0xff, 0xff],
        vec![0u8; collab::MAX_UPDATE_BYTES + 1],
    ] {
        assert!(matches!(
            collab::append_update(&pool, &alice, &reference, opened.epoch, &bad).await,
            Err(CabinetError::Policy(_))
        ));
    }
    assert!(matches!(
        collab::append_update(&pool, &alice, &reference, opened.epoch + 1, &good).await,
        Err(CabinetError::Policy(_))
    ));
    // Nothing from the refused calls reached the log.
    let reopened = collab::open(&pool, &alice, &reference).await.unwrap();
    assert!(reopened.updates.is_empty());
}
