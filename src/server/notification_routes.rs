//! Notification pages and read actions.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse as _, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use crate::errors::{AppError, AppResult};
use crate::{render, social};

use super::post_actions::safe_return_target;
use super::{AppState, CsrfForm, form_csrf, page_layout, require_user, validate_csrf};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/notifications", get(notifications))
        .route("/notifications/open", post(open_notification_group))
        .route("/notifications/read", post(mark_notifications_read))
}

#[derive(Deserialize)]
struct NotificationOpenForm {
    csrf: String,
    notification_ids: String,
    group_kind: Option<String>,
    group_target_post_id: Option<String>,
    return_to: String,
}

pub(super) async fn notifications(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let items = social::notification_groups(&state.pool, user.id).await?;
    let unread_count = social::unread_notification_count(&state.pool, user.id).await?;
    let body = render::notifications_page(&items, unread_count, &csrf);
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Notifications", &body).await?,
    ))
}

async fn open_notification_group(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NotificationOpenForm>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    if let Some(kind) = form.group_kind.as_deref() {
        let target_post_id = parse_notification_group_target(form.group_target_post_id.as_deref())?;
        social::mark_notification_group_read(&state.pool, user.id, kind, target_post_id).await?;
    } else {
        let notification_ids = parse_notification_ids(&form.notification_ids)?;
        social::mark_notification_ids_read(&state.pool, user.id, &notification_ids).await?;
    }
    let target = safe_return_target(&form.return_to).unwrap_or_else(|| "/notifications".to_owned());
    Ok(Redirect::to(&target).into_response())
}

pub(super) async fn mark_notifications_read(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::mark_notifications_read(&state.pool, user.id).await?;
    Ok(Redirect::to("/notifications").into_response())
}

fn parse_notification_ids(value: &str) -> AppResult<Vec<i64>> {
    if value.len() > 1024 {
        return Err(AppError::BadRequest(
            "notification group is too large".to_owned(),
        ));
    }
    let mut ids = Vec::new();
    for part in value.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = trimmed
            .parse::<i64>()
            .map_err(|_err| AppError::BadRequest("notification group is invalid".to_owned()))?;
        if id <= 0 {
            return Err(AppError::BadRequest(
                "notification group is invalid".to_owned(),
            ));
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
        if ids.len() > 80 {
            return Err(AppError::BadRequest(
                "notification group is too large".to_owned(),
            ));
        }
    }
    if ids.is_empty() {
        return Err(AppError::BadRequest(
            "notification group is invalid".to_owned(),
        ));
    }
    Ok(ids)
}

fn parse_notification_group_target(value: Option<&str>) -> AppResult<Option<i64>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let target = trimmed
        .parse::<i64>()
        .map_err(|_err| AppError::BadRequest("notification group target is invalid".to_owned()))?;
    if target <= 0 {
        return Err(AppError::BadRequest(
            "notification group target is invalid".to_owned(),
        ));
    }
    Ok(Some(target))
}
