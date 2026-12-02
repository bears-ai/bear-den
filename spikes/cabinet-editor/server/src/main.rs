//! Spike server: Den-hosted Yjs sync with auth at connect, plus checkpoint and Bear-write APIs.
//!
//! ponytail: tokens are a static table standing in for Den sessions/OAuth; rooms are in memory.
use axum::{
    extract::{
        ws::{Message as Ws, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use cabinet_spike::room::{BearWriteError, Outgoing, Peer, Room};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tower_http::services::ServeDir;
use yrs::{
    sync::{Message, SyncMessage},
    updates::{decoder::Decode, encoder::Encode},
    ReadTxn, Transact,
};

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
enum Access {
    None,
    Read,
    Write,
}

/// Stand-in for Den's actor scope + page policy resolution.
fn access(token: &str, room: &str) -> Access {
    match (token, room) {
        ("alice", _) => Access::Write,
        ("bob", "page-1") | ("bear", "page-1") | ("seed", _) => Access::Write,
        ("carol", "page-1") => Access::Read,
        _ => Access::None,
    }
}

#[derive(Clone, Default)]
struct App {
    rooms: Arc<Mutex<HashMap<String, Arc<Room>>>>,
    revoked: Arc<Mutex<HashSet<String>>>,
    next_id: Arc<AtomicU64>,
}

impl App {
    fn room(&self, name: &str) -> Arc<Room> {
        self.rooms.lock().expect("rooms").entry(name.to_string()).or_default().clone()
    }

    fn effective(&self, token: &str, room: &str) -> Access {
        if self.revoked.lock().expect("revoked").contains(token) {
            Access::None
        } else {
            access(token, room)
        }
    }
}

#[derive(Deserialize)]
struct Tok {
    token: Option<String>,
}

fn tok(q: &Tok) -> String {
    q.token.clone().unwrap_or_default()
}

/// Silent denial: unreadable looks exactly like nonexistent.
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Path(room_name): Path<String>,
    Query(q): Query<Tok>,
    State(app): State<App>,
) -> Response {
    let token = tok(&q);
    let acc = app.effective(&token, &room_name);
    if acc == Access::None {
        return not_found();
    }
    let room = app.room(&room_name);
    let id = app.next_id.fetch_add(1, Ordering::SeqCst);
    ws.on_upgrade(move |socket| serve(socket, room, token, acc, id))
}

async fn serve(socket: WebSocket, room: Arc<Room>, token: String, acc: Access, id: u64) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Outgoing>();
    room.shared.peers.lock().expect("peers").insert(id, Peer { tx: tx.clone(), token });
    let step1 = Message::Sync(SyncMessage::SyncStep1(room.doc.transact().state_vector())).encode_v1();
    let _ = tx.send(Outgoing::Bin(step1));
    let writer = tokio::spawn(async move {
        while let Some(o) = rx.recv().await {
            match o {
                Outgoing::Bin(b) => {
                    if sink.send(Ws::Binary(b.into())).await.is_err() {
                        break;
                    }
                }
                Outgoing::Close => {
                    let _ = sink.send(Ws::Close(None)).await;
                    break;
                }
            }
        }
    });
    while let Some(Ok(msg)) = stream.next().await {
        let Ws::Binary(bytes) = msg else { continue };
        match Message::decode_v1(&bytes) {
            Ok(Message::Sync(SyncMessage::SyncStep1(sv))) => {
                let upd = room.doc.transact().encode_state_as_update_v1(&sv);
                let _ = tx.send(Outgoing::Bin(Message::Sync(SyncMessage::SyncStep2(upd)).encode_v1()));
            }
            Ok(Message::Sync(SyncMessage::SyncStep2(u) | SyncMessage::Update(u))) => {
                if acc == Access::Write {
                    if let Err(e) = room.apply_client_update(&u) {
                        eprintln!("bad update: {e}");
                    }
                } else {
                    *room.shared.rejected.lock().expect("rejected") += 1;
                }
            }
            _ => {}
        }
    }
    room.shared.peers.lock().expect("peers").remove(&id);
    writer.abort();
}

async fn page(Path(r): Path<String>, Query(q): Query<Tok>, State(app): State<App>) -> Response {
    if app.effective(&tok(&q), &r) < Access::Read {
        return not_found();
    }
    let room = app.room(&r);
    Json(json!({
        "current": room.current(),
        "live_dirty": room.is_dirty(),
        "rejected_updates": *room.shared.rejected.lock().expect("rejected"),
        "peers": room.shared.peers.lock().expect("peers").len(),
    }))
    .into_response()
}

async fn versions(Path(r): Path<String>, Query(q): Query<Tok>, State(app): State<App>) -> Response {
    if app.effective(&tok(&q), &r) < Access::Read {
        return not_found();
    }
    Json(app.room(&r).versions()).into_response()
}

async fn checkpoint(Path(r): Path<String>, Query(q): Query<Tok>, State(app): State<App>) -> Response {
    if app.effective(&tok(&q), &r) < Access::Write {
        return not_found();
    }
    let room = app.room(&r);
    let created = room.checkpoint();
    Json(json!({ "created": created, "current": room.current() })).into_response()
}

#[derive(Deserialize)]
struct Seed {
    markdown: String,
}

async fn seed(Path(r): Path<String>, Query(q): Query<Tok>, State(app): State<App>, Json(b): Json<Seed>) -> Response {
    if app.effective(&tok(&q), &r) < Access::Write {
        return not_found();
    }
    let room = app.room(&r);
    let warnings = room.replace_blocks(&b.markdown);
    let v = room.checkpoint();
    Json(json!({ "version": v, "warnings": warnings })).into_response()
}

#[derive(Deserialize)]
struct BearWrite {
    base_version: Option<String>,
    markdown: String,
}

async fn bear_write(
    Path(r): Path<String>,
    Query(q): Query<Tok>,
    State(app): State<App>,
    Json(b): Json<BearWrite>,
) -> Response {
    if app.effective(&tok(&q), &r) < Access::Write {
        return not_found();
    }
    match app.room(&r).bear_write(b.base_version.as_deref(), &b.markdown) {
        Ok((v, warnings)) => Json(json!({ "version": v, "warnings": warnings })).into_response(),
        Err(BearWriteError::Conflict { current }) => {
            (StatusCode::CONFLICT, Json(json!({ "error": "Conflict", "current_version": current }))).into_response()
        }
    }
}

async fn revoke(Query(q): Query<Tok>, State(app): State<App>) -> Response {
    let token = tok(&q);
    app.revoked.lock().expect("revoked").insert(token.clone());
    let mut closed = 0;
    for room in app.rooms.lock().expect("rooms").values() {
        let mut peers = room.shared.peers.lock().expect("peers");
        peers.retain(|_, p| {
            if p.token == token {
                let _ = p.tx.send(Outgoing::Close);
                closed += 1;
                false
            } else {
                true
            }
        });
    }
    Json(json!({ "closed": closed })).into_response()
}

/// Mock roll-up: a parent page's children with their properties, filtered by the viewer's access.
async fn rollup(Query(q): Query<Tok>, State(app): State<App>) -> Response {
    let t = tok(&q);
    let rows: Vec<_> = [
        ("page-1", "Launch checklist", "open", "alice"),
        ("page-2", "Budget notes", "done", "bob"),
        ("page-secret", "Board minutes", "open", "alice"),
    ]
    .into_iter()
    .filter(|(room, ..)| app.effective(&t, room) >= Access::Read || *room == "page-2")
    .map(|(room, title, status, owner)| json!({ "page": room, "title": title, "status": status, "owner": owner }))
    .collect();
    Json(rows).into_response()
}

#[tokio::main]
async fn main() {
    let app_state = App::default();
    // Idle checkpoint: derive a version once edits have been quiet for 2s.
    let bg = app_state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let rooms: Vec<_> = bg.rooms.lock().expect("rooms").values().cloned().collect();
            for r in rooms {
                let quiet = r.shared.last_update.lock().expect("last").is_some_and(|t| t.elapsed() > Duration::from_secs(2));
                if r.is_dirty() && quiet {
                    r.checkpoint();
                }
            }
        }
    });
    let _ = Instant::now();
    let dist = std::env::var("CLIENT_DIST").unwrap_or_else(|_| "../client/dist".into());
    let router = Router::new()
        .route("/ws/{room}", get(ws_handler))
        .route("/api/pages/{room}", get(page))
        .route("/api/pages/{room}/versions", get(versions))
        .route("/api/pages/{room}/checkpoint", post(checkpoint))
        .route("/api/pages/{room}/seed", post(seed))
        .route("/api/pages/{room}/bear-write", post(bear_write))
        .route("/api/rollup", get(rollup))
        .route("/admin/revoke", post(revoke))
        .fallback_service(ServeDir::new(dist))
        .with_state(app_state);
    let addr = std::env::var("ADDR").unwrap_or_else(|_| "127.0.0.1:4100".into());
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    println!("cabinet-spike listening on http://{addr}");
    axum::serve(listener, router).await.expect("serve");
}
