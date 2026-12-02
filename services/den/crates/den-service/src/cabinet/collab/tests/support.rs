use crate::cabinet::{self, collab};
use den_cabinet::{
    ActorScope, CabinetItemRef, CabinetVersionRef, CreateItemRequest, ItemKind, ReadRequest,
};
use den_cabinet_collab::CollabDoc;
use den_core::execution_context::RuntimeContextLabel;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn user(pool: &PgPool) -> ActorScope {
    let suffix = Uuid::new_v4().simple().to_string();
    let username = format!("collabuser{}", &suffix[..12]);
    let user_id = sqlx::query_scalar!(
        "INSERT INTO users (email, username, display_name, passhash)
         VALUES ($1, $2, $3, 'x') RETURNING id",
        format!("{username}@example.invalid"),
        &username,
        &username,
    )
    .fetch_one(pool)
    .await
    .expect("create user");
    ActorScope::user(den_core::ids::UserId(user_id))
}

pub async fn bear(pool: &PgPool) -> ActorScope {
    let suffix = Uuid::new_v4().simple().to_string();
    let bear_id = sqlx::query_scalar!(
        "INSERT INTO bears (slug, name, cabinet_enabled) VALUES ($1, $2, true) RETURNING id",
        format!("collab-bear-{}", &suffix[..12]),
        "Collab Test Bear",
    )
    .fetch_one(pool)
    .await
    .expect("create bear");
    ActorScope::bear(
        den_core::ids::BearId::new(bear_id),
        RuntimeContextLabel::ChannelConversation,
    )
}

/// Create a page and return its reference and first version.
pub async fn page(
    pool: &PgPool,
    scope: &ActorScope,
    content: &str,
) -> (CabinetItemRef, CabinetVersionRef) {
    let view = cabinet::create_item(
        pool,
        CreateItemRequest {
            scope: scope.clone(),
            kind: ItemKind::Document,
            title: "Collab page".into(),
            content: content.into(),
            collection_ref: None,
            mission_ref: None,
            source_links: Vec::new(),
        },
    )
    .await
    .expect("create page");
    (
        view.version.cabinet_ref().clone(),
        view.version.version_ref().clone(),
    )
}

/// The page's current version as `(version_ref, revision, content)`.
pub async fn current(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
) -> (CabinetVersionRef, u32, String) {
    let view = cabinet::read(
        pool,
        ReadRequest {
            scope: scope.clone(),
            cabinet_ref: reference.clone(),
            version_ref: None,
        },
    )
    .await
    .expect("read page");
    (
        view.version.version_ref().clone(),
        view.version.revision(),
        view.version.content().to_string(),
    )
}

/// A browser replica rebuilt from what `open` hands a connecting client.
pub async fn replica(
    pool: &PgPool,
    scope: &ActorScope,
    reference: &CabinetItemRef,
) -> (CollabDoc, collab::OpenDocument) {
    let opened = collab::open(pool, scope, reference).await.expect("open");
    let doc = CollabDoc::restore(
        std::iter::once(opened.snapshot.as_slice()).chain(opened.updates.iter().map(Vec::as_slice)),
    )
    .expect("restore replica");
    (doc, opened)
}

/// An edit made on a replica, returned as the update a client would send.
pub fn edit(doc: &CollabDoc, markdown: &str) -> Vec<u8> {
    doc.replace_markdown(markdown)
        .update
        .expect("edit changes the body")
}

/// How a version was produced: `(origin, collab_log_position)`.
pub async fn provenance(pool: &PgPool, version: &CabinetVersionRef) -> (String, Option<i64>) {
    let row = sqlx::query!(
        "SELECT origin, collab_log_position FROM cabinet_item_versions WHERE version_ref = $1",
        version.as_str()
    )
    .fetch_one(pool)
    .await
    .expect("provenance");
    (row.origin, row.collab_log_position)
}
