//! Minimal, unauthenticated process health. No paths, counts or configuration are exposed.

use super::*;

pub(super) async fn live() -> Response {
    response(StatusCode::OK, "alive")
}

pub(super) async fn ready(State(state): State<Arc<AppState>>) -> Response {
    if status::is_ready(&state.pool, &state.paths).await {
        response(StatusCode::OK, "ready")
    } else {
        response(StatusCode::SERVICE_UNAVAILABLE, "not-ready")
    }
}

fn response(status: StatusCode, value: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"status":value})),
    )
        .into_response()
}
