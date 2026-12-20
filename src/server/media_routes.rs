//! Media processing routes and shared attachment lifecycle.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse as _, Redirect, Response};
use axum::routing::{get, post};

use crate::errors::{AppError, AppResult};
use crate::media::{MediaKind, jobs::conversion_requested};
use crate::{media, render};

use super::{
    AppState, CsrfForm, backups, form_csrf, page_layout, require_active_user, require_user,
    validate_csrf,
};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/uploads/read/{filename}", get(markdown::read))
        .route("/assets/markdown.css", get(markdown::stylesheet))
        .route("/media/processing", get(media_jobs))
        .route("/media/{id}/retry", post(retry_media))
}

mod attachments;
mod markdown;
pub(super) use attachments::{cleanup_post_uploads, cleanup_unattached, set_new_descriptions};

pub(super) async fn retry_media(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    media::jobs::retry(&state.pool, &state.settings, &state.ffmpeg, user.id, id)
        .await
        .map_err(bad)?;
    Ok(Redirect::to("/media/processing").into_response())
}

pub(super) async fn media_jobs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let owner = user.id;
    let jobs=state.pool.call(move |conn| {
        let mut statement=conn.prepare("SELECT m.id,m.original_filename,w.status,w.attempts,w.error,m.media_kind FROM media m JOIN media_work w ON w.media_id=COALESCE(m.canonical_media_id,m.id) WHERE m.owner_user_id=? ORDER BY w.status='done',m.id DESC LIMIT 256")?;
        Ok(statement.query_map([owner],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?)))?.collect::<Result<Vec<_>,_>>()?)
    }).await?;
    let mut body = render::page_header(
        "Media processing",
        "Original uploads remain available while conversion runs. One worker, at most 128 pending conversions. Up to three automatic attempts; explicit retries stop after nine total attempts.",
    );
    let owner = user.id;
    let used_bytes = state
        .pool
        .call(move |conn| {
            Ok(conn.query_row(
                "SELECT COALESCE(SUM(byte_len),0) FROM media WHERE owner_user_id=?",
                [owner],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .await?;
    let quota = if state.settings.storage.max_user_upload_bytes == 0 {
        "unlimited".to_owned()
    } else {
        backups::format_bytes(state.settings.storage.max_user_upload_bytes)
    };
    let _ = write!(
        body,
        "<p>Your uploaded bytes: {}. Active account quota: {quota}.</p>",
        backups::format_bytes(u64::try_from(used_bytes).map_err(bad)?)
    );
    let images = conversion_requested(&state.settings, &state.ffmpeg, MediaKind::Image);
    let videos = conversion_requested(&state.settings, &state.ffmpeg, MediaKind::Video);
    if !images {
        body.push_str("<p>WebP conversion is off. Original images are retained.</p>");
    }
    if !videos {
        body.push_str(
            "<p>WebM conversion is off. Original videos are retained, including silent videos.</p>",
        );
    }
    for (id, name, status, attempts, error, kind) in jobs {
        let enabled = (images && kind == "image") || (videos && kind == "video");
        let retry = if enabled && status == "failed" && attempts < 9 {
            format!(
                r#"<form method="post" action="/media/{id}/retry"><input type="hidden" name="csrf" value="{}"><button>Retry conversion</button></form>"#,
                esc(&csrf)
            )
        } else {
            String::new()
        };
        let _ = write!(
            body,
            r#"<article class="panel"><h2>{}</h2><p>{} · {} attempts</p><p>{}</p>{retry}</article>"#,
            esc(&name),
            esc(&status),
            attempts,
            esc(&error)
        );
    }
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Media processing", &body).await?,
    ))
}

fn bad(error: impl std::fmt::Display) -> AppError {
    AppError::BadRequest(error.to_string())
}

fn esc(value: &str) -> String {
    html_escape::encode_double_quoted_attribute(value).into_owned()
}
