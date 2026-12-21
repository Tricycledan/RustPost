//! Script-free, on-demand reader for an authorized original.

use axum::{
    Extension,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse as _, Response},
};
use std::sync::Arc;
use tokio::{io::AsyncReadExt as _, sync::Semaphore};

use crate::{
    render::markdown,
    server::{AppState, guards::MarkdownOriginal},
};

const MAX_BYTES: u64 = 128 * 1024;
const TOO_LARGE: &str = "This file exceeds the 128 KiB preview limit.";
static READERS: Semaphore = Semaphore::const_new(2);

pub(super) async fn stylesheet() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../../../assets/markdown.css"),
    )
        .into_response()
}

pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(MarkdownOriginal(key)): Extension<MarkdownOriginal>,
) -> Response {
    let Ok(permit) = READERS.try_acquire() else {
        return page(&key, Err("The reader is busy. Try again shortly."));
    };
    let path = state.paths.uploads_originals.join(&key);
    let Ok(metadata) = tokio::fs::symlink_metadata(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !metadata.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if metadata.len() > MAX_BYTES {
        return page(&key, Err(TOO_LARGE));
    }
    let Ok(file) = tokio::fs::File::open(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Also bound the actual read if the file changed after the metadata check.
    let mut bytes = Vec::new();
    match file.take(MAX_BYTES + 1).read_to_end(&mut bytes).await {
        Ok(n) if u64::try_from(n).unwrap_or(u64::MAX) > MAX_BYTES => {
            return page(&key, Err(TOO_LARGE));
        }
        Err(_) => return page(&key, Err("The file could not be read.")),
        Ok(_) => {}
    }
    let result = tokio::task::spawn_blocking(move || {
        // Keep the work permit until parsing ends, even on client disconnect.
        let _permit = permit;
        markdown::render(&bytes)
    })
    .await
    .unwrap_or(Err("The reader could not display this file."));
    page(&key, result)
}

fn page(key: &str, result: Result<String, &'static str>) -> Response {
    (
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_SECURITY_POLICY, "sandbox allow-downloads; default-src 'none'; style-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::HeaderName::from_static("x-dns-prefetch-control"), "off"),
        ],
        Html(markdown::page(key, result)),
    ).into_response()
}
