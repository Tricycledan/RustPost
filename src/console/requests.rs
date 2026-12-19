//! Aggregate HTTP counters; no paths, headers, user IDs or body data retained.
use std::sync::Arc;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};

pub use crate::server::status::Requests;

pub async fn observe(
    State(requests): State<Arc<Requests>>,
    request: Request,
    next: Next,
) -> Response {
    let _guard = requests.begin();
    let response = next.run(request).await;
    if response.status().is_server_error() {
        requests.record_server_error();
    }
    response
}
