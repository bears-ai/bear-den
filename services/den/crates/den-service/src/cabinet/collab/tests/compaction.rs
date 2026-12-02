use super::support::{current, edit, page, replica, user};
use crate::cabinet::collab;
use den_cabinet::CabinetError;
use sqlx::PgPool;

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[sqlx::test(migrations = "../../migrations")]
async fn erasure_compaction_drops_deleted_text_and_bumps_the_epoch(pool: PgPool) {
    let alice = user(&pool).await;
    let (reference, _) = page(&pool, &alice, "keep this\n\nSECRET-ERASE-ME\n").await;
    let (doc, opened) = replica(&pool, &alice, &reference).await;
    let removal = edit(&doc, "keep this\n");
    collab::append_update(&pool, &alice, &reference, opened.epoch, &removal)
        .await
        .unwrap();

    // Before compaction the removed text is still recoverable from the stored log/snapshot.
    let stored = sqlx::query_scalar!(
        "SELECT snapshot FROM cabinet_collab_documents d JOIN cabinet_items i ON i.id = d.item_id
         WHERE i.cabinet_ref = $1",
        reference.as_str()
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(contains(&stored, "SECRET-ERASE-ME"));

    let epoch = collab::compact(&pool, &reference, true).await.unwrap();
    assert_eq!(epoch, opened.epoch + 1);
    let after = collab::open(&pool, &alice, &reference).await.unwrap();
    assert!(
        after.updates.is_empty(),
        "the log is folded into the snapshot"
    );
    assert!(!contains(&after.snapshot, "SECRET-ERASE-ME"));
    assert_eq!(
        current(&pool, &alice, &reference).await.2,
        "keep this\n",
        "edits were versioned first"
    );

    // A client that still holds the old epoch cannot push state back in.
    let resurrect = edit(&doc, "keep this\n\nSECRET-ERASE-ME\n");
    assert!(matches!(
        collab::append_update(&pool, &alice, &reference, opened.epoch, &resurrect).await,
        Err(CabinetError::Policy(_))
    ));
}

#[sqlx::test(migrations = "../../migrations")]
async fn routine_compaction_keeps_the_epoch_and_the_content(pool: PgPool) {
    let alice = user(&pool).await;
    let (reference, _) = page(&pool, &alice, "one\n").await;
    let (doc, opened) = replica(&pool, &alice, &reference).await;
    let update = edit(&doc, "one\n\ntwo\n");
    collab::append_update(&pool, &alice, &reference, opened.epoch, &update)
        .await
        .unwrap();

    assert_eq!(
        collab::compact(&pool, &reference, false).await.unwrap(),
        opened.epoch
    );
    let (rebuilt, after) = replica(&pool, &alice, &reference).await;
    assert!(after.updates.is_empty());
    assert_eq!(rebuilt.render().markdown, "one\n\ntwo\n");
    // The same client can keep editing at the unchanged epoch.
    let more = edit(&doc, "one\n\ntwo\n\nthree\n");
    collab::append_update(&pool, &alice, &reference, after.epoch, &more)
        .await
        .unwrap();
}
