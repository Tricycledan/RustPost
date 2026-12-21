//! Poll input, ballots and closing.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse as _, Redirect, Response};
use axum::routing::post;

use crate::errors::{AppError, AppResult, ComposerField};
use crate::social;

use super::{AppState, CsrfForm, ParsedPostCreate, require_active_user, validate_csrf};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/polls/{id}/vote", post(vote))
        .route("/polls/{id}/close", post(close_poll))
}

pub(super) fn poll_close_time(form: &ParsedPostCreate) -> AppResult<Option<i64>> {
    social::drafts::parse_utc(&form.poll_closes_at).map_err(|_| {
        AppError::InvalidComposerField(
            ComposerField::PollClosesAt,
            "Enter a valid poll close time in UTC.".to_owned(),
        )
    })
}

pub(super) fn poll_spec(form: &ParsedPostCreate) -> AppResult<Option<social::polls::PollSpec>> {
    use social::polls::{PollInputError, PollSpec};

    PollSpec::parse_input(
        &form.poll_options,
        form.poll_multiple,
        poll_close_time(form)?,
    )
    .map_err(|error| {
        let field = match error {
            PollInputError::Choices(_) => ComposerField::PollOptions,
            PollInputError::CloseTime => ComposerField::PollClosesAt,
        };
        AppError::InvalidComposerField(field, error.to_string())
    })
}

pub(super) async fn vote(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(fields): Form<Vec<(String, String)>>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    let mut tokens = fields
        .iter()
        .filter(|(key, _)| key == "csrf")
        .map(|(_, value)| value);
    let token = tokens.next().ok_or(AppError::Csrf)?;
    if tokens.next().is_some() {
        return Err(AppError::Csrf);
    }
    validate_csrf(&state.pool, &headers, token).await?;
    let choices = fields
        .iter()
        .filter(|(key, _)| key == "choice")
        .map(|(_, value)| value.parse::<i64>().map_err(bad))
        .collect::<AppResult<Vec<_>>>()?;
    social::polls::vote(&state.pool, user.id, id, choices)
        .await
        .map_err(bad)?;
    Ok(Redirect::to(&format!("/posts/{id}")).into_response())
}

pub(super) async fn close_poll(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::polls::close(&state.pool, user.id, id)
        .await
        .map_err(bad)?;
    Ok(Redirect::to(&format!("/posts/{id}")).into_response())
}

fn bad(error: impl std::fmt::Display) -> AppError {
    AppError::BadRequest(error.to_string())
}
