//! `GET /cabinet/{cabinet_ref}/collab`: the live-editing WebSocket (ADR-0057, Cabinet Phase 7).
//!
//! Disabled unless `CABINET_COLLAB` is set. A browser sends session cookies on a WebSocket
//! handshake from any site, so the upgrade enforces the same-origin rule Cabinet applies to
//! mutations; authorization is re-evaluated by the service on every write.

mod rooms;
mod session;
mod wire;

#[cfg(test)]
mod tests;

pub use rooms::Rooms;

use super::{cabinet_error, parse_item_ref, require_user_scope};
use crate::{auth_backend::AuthSession, errors::CustomError, web::AppState};
use axum::{
    extract::{ws::WebSocketUpgrade, Path, State},
    http::HeaderMap,
    response::Response,
    routing::get,
    Router,
};
use den_service::cabinet::collab::{self, MAX_UPDATE_BYTES};

/// One update plus y-protocol framing overhead.
const MAX_MESSAGE_BYTES: usize = MAX_UPDATE_BYTES + 1024;

pub fn router() -> Router<AppState> {
    Router::new().route("/cabinet/{cabinet_ref}/collab", get(upgrade))
}

async fn upgrade(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Path(cabinet_ref): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, CustomError> {
    if !state.config.cabinet_collab_enabled {
        return Err(CustomError::NotFound("no such route".to_string()));
    }
    let scope = require_user_scope(&auth_session)?;
    if !state
        .config
        .cabinet_web_origin
        .as_ref()
        .is_some_and(|origin| crate::surface::mutation_origin_allowed(&headers, origin))
    {
        return Err(CustomError::Authentication(
            "live editing requires a same-origin Origin header".to_string(),
        ));
    }
    let page = parse_item_ref(&cabinet_ref)?;
    // Authorize and seed before upgrading so a denied reader gets the usual silent 404.
    let opened = collab::open(state.sqlx_pool(), &scope, &page)
        .await
        .map_err(cabinet_error)?;
    let pool = state.sqlx_pool().clone();
    let rooms = state.cabinet_rooms.clone();
    Ok(ws
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| session::Session::run(socket, pool, rooms, scope, page, opened)))
}
