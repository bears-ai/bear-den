//! Live-editing socket behavior over a real TCP connection.

mod support;

use den_cabinet::{CabinetPolicy, ReadRequest};
use den_service::cabinet as cabinet_service;
use sqlx::PgPool;
use support::{Client, Server};

const SEED: &str = "one\n\ntwo\n";

#[sqlx::test(migrations = "../../migrations")]
async fn collaborators_converge_and_an_explicit_save_publishes_a_version(pool: PgPool) {
    let server = Server::start(pool.clone(), true).await;
    let (alice, bob) = (server.user("alice").await, server.user("bob").await);
    let page = server.page(alice, SEED).await;
    cabinet_service::pages::configure(
        &pool,
        &den_cabinet::ActorScope::user(den_core::ids::UserId(alice)),
        &page,
        CabinetPolicy::default(),
        &[alice, bob],
        &[],
        &[],
    )
    .await
    .unwrap();

    let mut a = Client::connect(&server, alice, &page).await.unwrap();
    let mut b = Client::connect(&server, bob, &page).await.unwrap();
    assert!(a.hello.can_write && b.hello.can_write);
    assert_eq!(
        a.hello.schema_version,
        den_service::cabinet::collab::SCHEMA_VERSION
    );
    assert_eq!(a.hello.epoch, 1);

    a.edit("one\n\ntwo (alice)\n").await;
    b.expect_update().await;
    assert_eq!(b.markdown(), "one\n\ntwo (alice)\n");
    b.edit("one (bob)\n\ntwo (alice)\n").await;
    a.expect_update().await;

    let saved = a.save().await;
    assert!(saved.is_some(), "live edits become a version");
    let current = cabinet_service::read(
        &pool,
        ReadRequest {
            scope: den_cabinet::ActorScope::user(den_core::ids::UserId(alice)),
            cabinet_ref: page,
            version_ref: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(current.version.content(), "one (bob)\n\ntwo (alice)\n");
    assert_eq!(
        a.save().await,
        None,
        "saving again with no changes creates nothing"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_late_joiner_receives_edits_that_happened_before_it_connected(pool: PgPool) {
    let server = Server::start(pool, true).await;
    let alice = server.user("alice").await;
    let page = server.page(alice, SEED).await;
    let mut first = Client::connect(&server, alice, &page).await.unwrap();
    first.edit("one\n\nlater\n").await;
    // The update is persisted before the next connection's snapshot is read.
    first.save().await;
    let second = Client::connect(&server, alice, &page).await.unwrap();
    assert_eq!(second.markdown(), "one\n\nlater\n");
}

#[sqlx::test(migrations = "../../migrations")]
async fn strangers_wrong_origins_and_the_disabled_flag_are_refused_at_the_handshake(pool: PgPool) {
    let server = Server::start(pool.clone(), true).await;
    let (alice, mallory) = (server.user("alice").await, server.user("mallory").await);
    let page = server.page(alice, SEED).await;
    cabinet_service::pages::configure(
        &pool,
        &den_cabinet::ActorScope::user(den_core::ids::UserId(alice)),
        &page,
        CabinetPolicy::default(),
        &[alice],
        &[],
        &[],
    )
    .await
    .unwrap();

    let stranger = Client::connect(&server, mallory, &page).await;
    assert_eq!(
        stranger.err(),
        Some(404),
        "unreadable pages look nonexistent"
    );
    let cross_site =
        Client::connect_with_origin(&server, alice, &page, "https://evil.example").await;
    assert_eq!(cross_site.err(), Some(401));

    let off = Server::start(pool, false).await;
    assert_eq!(Client::connect(&off, alice, &page).await.err(), Some(404));
}

#[sqlx::test(migrations = "../../migrations")]
async fn garbage_and_unknown_controls_close_the_connection_without_touching_the_document(
    pool: PgPool,
) {
    let server = Server::start(pool, true).await;
    let alice = server.user("alice").await;
    let page = server.page(alice, SEED).await;
    let mut client = Client::connect(&server, alice, &page).await.unwrap();
    client.send_binary(vec![0xff, 0xff, 0xff]).await;
    assert_eq!(client.expect_close().await, Some(1007));

    let mut other = Client::connect(&server, alice, &page).await.unwrap();
    other.send_text("{\"type\":\"explode\"}").await;
    assert_eq!(other.expect_close().await, Some(1007));
    server.assert_rooms_close().await;
    // A fresh replica still sees the untouched seed.
    let fresh = Client::connect(&server, alice, &page).await.unwrap();
    assert_eq!(fresh.markdown(), SEED);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_write_after_an_erasure_compaction_resets_the_connection(pool: PgPool) {
    let server = Server::start(pool.clone(), true).await;
    let alice = server.user("alice").await;
    let page = server.page(alice, SEED).await;
    let mut client = Client::connect(&server, alice, &page).await.unwrap();
    let epoch = den_service::cabinet::collab::compact(&pool, &page, true)
        .await
        .unwrap();
    assert_eq!(epoch, client.hello.epoch + 1);

    client.edit("one\n\nstale\n").await;
    assert_eq!(
        client.expect_close().await,
        Some(4409),
        "the client must reload, not resurrect text"
    );
    let fresh = Client::connect(&server, alice, &page).await.unwrap();
    assert_eq!(fresh.hello.epoch, epoch);
    assert_eq!(fresh.markdown(), SEED, "the stale edit was never stored");
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_edit_page_offers_the_live_editor_only_when_enabled_and_always_keeps_the_form(
    pool: PgPool,
) {
    let on = Server::start(pool.clone(), true).await;
    let alice = on.user("alice").await;
    let page = on.page(alice, SEED).await;
    let edit = format!("/cabinet/{}/edit", page.as_str());

    let live = on.get(alice, &edit).await;
    assert!(live.contains("id=\"cabinet-collab\""), "{live}");
    assert!(live.contains("/assets/cabinet-editor/main.js"));
    assert!(
        live.contains("id=\"classic-edit\""),
        "the form is the no-JavaScript fallback"
    );

    let classic = on.get(alice, &format!("{edit}?classic=true")).await;
    assert!(!classic.contains("cabinet-collab"));
    assert!(classic.contains("id=\"classic-edit\""));

    let off = Server::start(pool, false).await;
    assert!(!off.get(alice, &edit).await.contains("cabinet-collab"));
}
