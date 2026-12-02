use super::support::{bear, current, edit, page, provenance, replica, user};
use crate::cabinet::{self, collab, pages};
use den_cabinet::{
    CabinetError, CabinetPolicy, ReviewDecision, ReviewRequest, ReviewState, UpdateItemRequest,
};
use sqlx::PgPool;

fn write(
    scope: &den_cabinet::ActorScope,
    reference: &den_cabinet::CabinetItemRef,
    base: &den_cabinet::CabinetVersionRef,
    content: &str,
) -> UpdateItemRequest {
    UpdateItemRequest {
        scope: scope.clone(),
        cabinet_ref: reference.clone(),
        content: content.into(),
        base_version: base.clone(),
        title: None,
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn bear_write_folds_live_edits_first_and_keeps_concurrent_work(pool: PgPool) {
    let alice = user(&pool).await;
    let bob = user(&pool).await;
    let bear = bear(&pool).await;
    let (reference, first) = page(&pool, &alice, "alpha\n\nbeta\n\ngamma\n").await;
    let (alice_doc, opened) = replica(&pool, &alice, &reference).await;
    let (bob_doc, _) = replica(&pool, &bob, &reference).await;

    // Alice's edit is live but not yet checkpointed when the Bear arrives with a stale base.
    let update = edit(&alice_doc, "alpha\n\nbeta (alice)\n\ngamma\n");
    collab::append_update(&pool, &alice, &reference, opened.epoch, &update)
        .await
        .unwrap();
    let Err(CabinetError::Conflict { current_version }) =
        cabinet::update_item(&pool, write(&bear, &reference, &first, "nope\n")).await
    else {
        panic!("a base that predates live edits must conflict");
    };
    assert_ne!(
        current_version, first,
        "the conflict names the folded-in checkpoint"
    );
    assert!(current(&pool, &alice, &reference)
        .await
        .2
        .contains("beta (alice)"));

    // With the right base the write applies as a diff authored by the Bear...
    let written = cabinet::update_item(
        &pool,
        write(
            &bear,
            &reference,
            &current_version,
            "alpha EDITED\n\nbeta (alice)\n\ngamma\n",
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        provenance(&pool, written.version.version_ref()).await.0,
        "collab_write"
    );

    // ...and Bob, still holding the old replica, edits another block before syncing.
    let bob_update = edit(&bob_doc, "alpha\n\nbeta\n\ngamma (bob)\n");
    collab::append_update(&pool, &bob, &reference, opened.epoch, &bob_update)
        .await
        .unwrap();
    collab::checkpoint_idle(&pool, &reference).await.unwrap();
    assert_eq!(
        current(&pool, &alice, &reference).await.2,
        "alpha EDITED\n\nbeta (alice)\n\ngamma (bob)\n"
    );
}

/// The core invariant: after any interleaving, a replica rebuilt from storage renders exactly
/// the current version's content, and every derived version records a non-decreasing position.
#[sqlx::test(migrations = "../../migrations")]
async fn collab_state_never_drifts_from_current_version(pool: PgPool) {
    let alice = user(&pool).await;
    let bear = bear(&pool).await;
    let (reference, _) = page(&pool, &alice, "b0\n\nb1\n\nb2\n\nb3\n").await;
    let (doc, opened) = replica(&pool, &alice, &reference).await;

    let mut positions = vec![];
    for round in 0..4 {
        let live = format!("b0 live{round}\n\nb1\n\nb2\n\nb3\n");
        let update = edit(&doc, &live);
        collab::append_update(&pool, &alice, &reference, opened.epoch, &update)
            .await
            .unwrap();
        let (base, ..) = current(&pool, &alice, &reference).await;
        // Folding live edits moves `current`; the Bear must use the post-checkpoint base.
        let stale = cabinet::update_item(&pool, write(&bear, &reference, &base, "x\n")).await;
        let Err(CabinetError::Conflict { current_version }) = stale else {
            panic!("round {round}: live edits must invalidate the caller's base");
        };
        let written = cabinet::update_item(
            &pool,
            write(
                &bear,
                &reference,
                &current_version,
                &format!("b0 live{round}\n\nb1\n\nb2\n\nbear{round}\n"),
            ),
        )
        .await
        .unwrap();
        positions.push(
            provenance(&pool, written.version.version_ref())
                .await
                .1
                .unwrap(),
        );
    }
    collab::checkpoint_idle(&pool, &reference).await.unwrap();

    assert!(positions.windows(2).all(|w| w[0] <= w[1]), "{positions:?}");
    let (rebuilt, _) = replica(&pool, &alice, &reference).await;
    assert_eq!(
        rebuilt.render().markdown,
        current(&pool, &alice, &reference).await.2
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn pages_without_a_document_keep_the_original_write_path(pool: PgPool) {
    let alice = user(&pool).await;
    let bear = bear(&pool).await;
    let (reference, first) = page(&pool, &alice, "plain\n").await;
    // Raw, non-canonical Markdown is stored verbatim when no document exists.
    let written = cabinet::update_item(&pool, write(&bear, &reference, &first, "plain   spaced\n"))
        .await
        .unwrap();
    assert_eq!(written.version.content(), "plain   spaced\n");
    assert_eq!(
        provenance(&pool, written.version.version_ref()).await,
        ("write".into(), None)
    );
    let documents = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM cabinet_collab_documents")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        documents, 0,
        "writes never create documents; only opening does"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn approved_proposals_are_applied_to_the_live_body(pool: PgPool) {
    let alice = user(&pool).await;
    let bear = bear(&pool).await;
    let (reference, first) = page(&pool, &alice, "keep\n\nreplace me\n").await;
    pages::configure(
        &pool,
        &alice,
        &reference,
        CabinetPolicy {
            review_required: true,
            ..Default::default()
        },
        &[],
        &[],
        &[],
    )
    .await
    .unwrap();
    let (doc, opened) = replica(&pool, &alice, &reference).await;

    let proposal = cabinet::update_item(
        &pool,
        write(&bear, &reference, &first, "keep\n\nreplaced\n"),
    )
    .await
    .unwrap();
    assert_eq!(proposal.version.review(), ReviewState::Pending);
    assert_eq!(
        current(&pool, &alice, &reference).await.0,
        first,
        "proposals do not publish"
    );
    assert_eq!(
        doc.render().markdown,
        "keep\n\nreplace me\n",
        "nor touch the live body"
    );

    pages::review(
        &pool,
        ReviewRequest {
            scope: alice.clone(),
            cabinet_ref: reference.clone(),
            version_ref: proposal.version.version_ref().clone(),
            decision: ReviewDecision::Approved,
            rationale: "looks right".into(),
        },
    )
    .await
    .unwrap();

    let (version, revision, content) = current(&pool, &alice, &reference).await;
    assert_eq!(content, "keep\n\nreplaced\n");
    assert_eq!(
        revision, 3,
        "the proposal row stays as the review audit; a derived version is current"
    );
    assert_ne!(&version, proposal.version.version_ref());
    assert_eq!(provenance(&pool, &version).await.0, "collab_write");
    let (rebuilt, after) = replica(&pool, &alice, &reference).await;
    assert_eq!(rebuilt.render().markdown, content);
    assert_eq!(after.epoch, opened.epoch);
}
