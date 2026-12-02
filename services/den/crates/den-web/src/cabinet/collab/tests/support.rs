//! A real-socket harness: the Cabinet router on an ephemeral port and a typed protocol client.

use super::super::Rooms;
use crate::{
    auth_backend::{AuthSession, Backend},
    web::AppState,
};
use axum::{
    body::Body,
    extract::Path,
    http::{header, Request, StatusCode},
    routing::get,
    Router,
};
use axum_login::{login_required, tower_sessions::SessionManagerLayer, AuthnBackend};
use den_cabinet::{ActorScope, CabinetItemRef, CreateItemRequest, ItemKind};
use den_cabinet_collab::{
    protocol::{self, Frame},
    CollabDoc,
};
use den_core::ids::UserId;
use den_service::cabinet as cabinet_service;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use sqlx::PgPool;
use std::{future::IntoFuture, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Error, Message},
    MaybeTlsStream, WebSocketStream,
};
use tower::ServiceExt;
use tower_sessions_sqlx_store::PostgresStore;

const ORIGIN: &str = "https://cabinet.example";
const PATIENCE: Duration = Duration::from_secs(5);

async fn test_login(Path(id): Path<i32>, mut session: AuthSession) -> StatusCode {
    let user = session.backend.get_user(&id).await.unwrap().unwrap();
    session.login(&user).await.unwrap();
    StatusCode::OK
}

pub struct Server {
    app: Router,
    addr: SocketAddr,
    pool: PgPool,
    rooms: Rooms,
}

impl Server {
    pub async fn start(pool: PgPool, collab_enabled: bool) -> Self {
        let store = PostgresStore::new(pool.clone());
        store.migrate().await.unwrap();
        let mut config = crate::config::Config::test_stub();
        config.templates_dir = format!("{}/src/templates", env!("CARGO_MANIFEST_DIR"));
        config.cabinet_web_origin = Some(ORIGIN.parse().unwrap());
        config.cabinet_collab_enabled = collab_enabled;
        let mut state = AppState::test_with_template_env(
            pool.clone(),
            crate::template_environment(&config),
            Arc::new(config),
        );
        state.surface = crate::config::WebSurface::Cabinet;
        let rooms = state.cabinet_rooms.clone();
        let app = Router::new()
            .merge(
                crate::cabinet::router()
                    .route_layer(login_required!(Backend, login_url = "/login")),
            )
            .route("/test-login/{id}", get(test_login))
            .with_state(state)
            .layer(
                axum_login::AuthManagerLayerBuilder::new(
                    Backend::new(pool.clone()),
                    SessionManagerLayer::new(store),
                )
                .build(),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app.clone()).into_future());
        Self {
            app,
            addr,
            pool,
            rooms,
        }
    }

    pub async fn user(&self, username: &str) -> i32 {
        let email = format!("{username}@example.test");
        let hash = password_auth::generate_hash("test-password");
        sqlx::query_scalar!(
            "INSERT INTO users (username, email, display_name, passhash, is_admin) VALUES ($1, $2, $1, $3, $4) RETURNING id",
            username, email, hash, false
        ).fetch_one(&self.pool).await.unwrap()
    }

    pub async fn page(&self, owner: i32, content: &str) -> CabinetItemRef {
        cabinet_service::create_item(
            &self.pool,
            CreateItemRequest {
                scope: ActorScope::user(UserId(owner)),
                kind: ItemKind::Document,
                title: "Live page".into(),
                content: content.into(),
                collection_ref: None,
                mission_ref: None,
                source_links: vec![],
            },
        )
        .await
        .unwrap()
        .version
        .cabinet_ref()
        .clone()
    }

    /// GET a page as `user` and return its body.
    pub async fn get(&self, user: i32, path: &str) -> String {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::COOKIE, self.cookie(user).await)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn cookie(&self, user: i32) -> String {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/test-login/{user}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    /// Rooms are removed once the last connection's task finishes, shortly after the close.
    pub async fn assert_rooms_close(&self) {
        for _ in 0..50 {
            if self.rooms.open_rooms() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("rooms were not released");
    }
}

#[derive(Debug, Deserialize)]
pub struct Hello {
    pub epoch: i32,
    pub schema_version: i16,
    pub can_write: bool,
}

#[derive(Deserialize)]
struct Saved {
    version_ref: Option<String>,
}

pub struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    doc: CollabDoc,
    pub hello: Hello,
}

impl Client {
    /// Connect and complete the sync handshake. `Err` carries the HTTP status of a refusal.
    pub async fn connect(server: &Server, user: i32, page: &CabinetItemRef) -> Result<Self, u16> {
        Self::connect_with_origin(server, user, page, ORIGIN).await
    }

    pub async fn connect_with_origin(
        server: &Server,
        user: i32,
        page: &CabinetItemRef,
        origin: &str,
    ) -> Result<Self, u16> {
        let mut request = format!("ws://{}/cabinet/{}/collab", server.addr, page.as_str())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, server.cookie(user).await.parse().unwrap());
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
        let (ws, _) = match connect_async(request).await {
            Ok(connected) => connected,
            Err(Error::Http(response)) => return Err(response.status().as_u16()),
            Err(other) => panic!("unexpected connect failure: {other}"),
        };
        let mut client = Self {
            ws,
            doc: CollabDoc::new(),
            hello: Hello {
                epoch: 0,
                schema_version: 0,
                can_write: false,
            },
        };
        client.hello = serde_json::from_str(&client.next_text().await).unwrap();
        client.handshake().await;
        Ok(client)
    }

    async fn handshake(&mut self) {
        let Frame::SyncStep1(server_vector) = self.next_frame().await else {
            panic!("the server opens with sync step 1");
        };
        self.send_binary(protocol::sync_step1(&self.doc)).await;
        self.send_binary(protocol::sync_step2(&self.doc, &server_vector).unwrap())
            .await;
        // Relayed updates from other peers may arrive first; apply them and keep waiting.
        loop {
            match self.next_frame().await {
                Frame::SyncStep2(update) => {
                    self.doc.apply_update(&update).unwrap();
                    return;
                }
                Frame::Update(update) => self.doc.apply_update(&update).unwrap(),
                other => panic!("unexpected frame during handshake: {other:?}"),
            }
        }
    }

    async fn next_message(&mut self) -> Message {
        timeout(PATIENCE, self.ws.next())
            .await
            .expect("timed out waiting for the server")
            .expect("socket closed")
            .expect("socket error")
    }

    async fn next_text(&mut self) -> String {
        loop {
            match self.next_message().await {
                Message::Text(text) => return text.as_str().to_owned(),
                Message::Binary(bytes) => self.absorb(&bytes),
                other => panic!("expected text, got {other:?}"),
            }
        }
    }

    async fn next_frame(&mut self) -> Frame {
        loop {
            match self.next_message().await {
                Message::Binary(bytes) => return protocol::decode(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("expected a sync frame, got {other:?}"),
            }
        }
    }

    fn absorb(&self, bytes: &[u8]) {
        if let Frame::Update(update) | Frame::SyncStep2(update) = protocol::decode(bytes).unwrap() {
            self.doc.apply_update(&update).unwrap();
        }
    }

    pub fn markdown(&self) -> String {
        self.doc.render().markdown
    }

    /// Change the local replica and send the resulting update.
    pub async fn edit(&mut self, markdown: &str) {
        let update = self
            .doc
            .replace_markdown(markdown)
            .update
            .expect("edit changes the body");
        self.send_binary(protocol::update_frame(update)).await;
    }

    /// Wait for a peer's update and apply it to the local replica.
    pub async fn expect_update(&mut self) {
        let Frame::Update(update) = self.next_frame().await else {
            panic!("expected a relayed update");
        };
        self.doc.apply_update(&update).unwrap();
    }

    /// Explicit save; the new version ref, or `None` when nothing had changed.
    pub async fn save(&mut self) -> Option<String> {
        self.send_text("{\"type\":\"save\"}").await;
        serde_json::from_str::<Saved>(&self.next_text().await)
            .unwrap()
            .version_ref
    }

    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.unwrap();
    }

    pub async fn send_text(&mut self, text: &str) {
        self.ws.send(Message::text(text)).await.unwrap();
    }

    /// The close code the server ended the connection with.
    pub async fn expect_close(&mut self) -> Option<u16> {
        loop {
            match timeout(PATIENCE, self.ws.next()).await.expect("timed out") {
                Some(Ok(Message::Close(frame))) => return frame.map(|frame| u16::from(frame.code)),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return None,
            }
        }
    }
}
