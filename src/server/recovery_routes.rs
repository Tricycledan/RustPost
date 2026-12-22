//! Recovery phrase setup in Settings and the signed-out password reset.

use super::auth_routes::credential_actor;
use super::settings::SettingsSave;
use super::*;
use crate::recovery::{self, Disable, Issue, Phrase};

/// One answer for every account state, so it cannot reveal who has an account,
/// who enrolled, or which part of the submission was wrong.
const REFUSED: &str = "That username and recovery phrase can't be used to reset a password. Check both and try again. A phrase stops working once it has been used, replaced or turned off.";
const WRONG_PASSWORD: &str = "Password is incorrect. Your recovery settings have not changed.";
/// Decided from the text alone, before any account is looked up.
const MALFORMED: &str = "Enter the 12 words of your recovery phrase in order, separated by spaces. One or more words are missing, extra or misspelled.";

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/reset-password", get(reset_form).post(reset))
        .route("/settings/recovery-phrase", get(setup).post(issue))
        .route("/settings/recovery-phrase/disable", post(disable))
}

#[derive(Deserialize)]
struct IssueForm {
    csrf: String,
    current_password: String,
    replaces: String,
}

#[derive(Deserialize)]
struct DisableForm {
    csrf: String,
    current_password: String,
    issue_id: String,
}

#[derive(Deserialize)]
struct ResetForm {
    username: String,
    recovery_phrase: String,
    new_password: String,
    confirm_new_password: String,
}

async fn setup(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    setup_response(&state, &user, &headers, StatusCode::OK, None).await
}

async fn setup_response(
    state: &AppState,
    user: &CurrentUser,
    headers: &HeaderMap,
    status: StatusCode,
    error: Option<&str>,
) -> AppResult<Response> {
    let csrf = form_csrf(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let enrollment = recovery::enrollment(&state.pool, user.id).await?;
    let body = render::recovery_setup_page(enrollment.as_ref(), &csrf, error);
    let page = page_layout(state, Some(user), Some(&csrf), "Recovery phrase", &body).await?;
    Ok((status, Html(page)).into_response())
}

/// Shows a new phrase in the response itself. There is nothing to redirect to
/// because the phrase is not kept anywhere it could be read from again.
async fn issue(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<IssueForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    // Load everything the page needs first. A failure after the phrase is
    // stored would replace the old one with a phrase nobody has seen.
    let csrf = form_csrf(&state, &headers).await?;
    let context = layout_context(&state, Some(&user)).await?;
    let (status, error) = match recovery::issue(
        &state.pool,
        user.id,
        &form.current_password,
        &form.replaces,
    )
    .await?
    {
        Issue::Issued(phrase) => {
            let body = render::recovery_phrase_page(&phrase, !form.replaces.is_empty());
            let page = render::layout_with_context(
                Some(&user),
                csrf.as_deref(),
                "Save your recovery phrase",
                &body,
                &state.settings.site.name,
                &context,
            );
            return Ok(Html(page).into_response());
        }
        Issue::WrongPassword => (StatusCode::UNAUTHORIZED, WRONG_PASSWORD),
        Issue::Stale => (
            StatusCode::CONFLICT,
            "Your recovery settings changed after this form was opened, so no new phrase was created. If you did not save the latest phrase, create a replacement below.",
        ),
    };
    setup_response(&state, &user, &headers, status, Some(error)).await
}

async fn disable(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<DisableForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let (status, error) = match recovery::disable(
        &state.pool,
        user.id,
        &form.current_password,
        &form.issue_id,
    )
    .await?
    {
        Disable::Disabled => return Ok(SettingsSave::RecoveryDisabled.redirect()),
        Disable::WrongPassword => (StatusCode::UNAUTHORIZED, WRONG_PASSWORD),
        Disable::Stale => (
            StatusCode::CONFLICT,
            "Your recovery settings changed after this form was opened, so nothing was turned off. The current settings are shown below.",
        ),
    };
    setup_response(&state, &user, &headers, status, Some(error)).await
}

async fn reset_form(State(state): State<Arc<AppState>>) -> AppResult<Response> {
    reset_response(&state, "", StatusCode::OK, None).await
}

async fn reset_response(
    state: &AppState,
    username: &str,
    status: StatusCode,
    error: Option<&str>,
) -> AppResult<Response> {
    let body =
        render::password_reset_form(username, error, state.settings.accounts.min_password_length);
    let page = page_layout(state, None, None, "Reset password", &body).await?;
    Ok((status, Html(page)).into_response())
}

async fn reset(
    State(state): State<Arc<AppState>>,
    Extension(security): Extension<csrf::RequestSecurity>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Form(form): Form<ResetForm>,
) -> AppResult<Response> {
    let refuse = |status, message| reset_response(&state, &form.username, status, Some(message));
    if form.new_password != form.confirm_new_password {
        return refuse(
            StatusCode::BAD_REQUEST,
            "The passwords do not match. Enter the same password in both fields.",
        )
        .await;
    }
    if let Err(error) = crate::validation::validate_password(&form.new_password, &state.settings) {
        return refuse(StatusCode::BAD_REQUEST, &error.to_string()).await;
    }
    // Counted before the phrase is examined, so parallel guesses cannot all
    // pass a check that only looks at finished attempts.
    rate_limit::Limit::new(
        rate_limit::Scope::PasswordReset,
        credential_actor(security, addr, &form.username),
        state.settings.moderation.failed_login_attempts_per_15m,
    )
    .check_and_record(&state.pool)
    .await?;
    let Some(phrase) = Phrase::parse(&form.recovery_phrase) else {
        return refuse(StatusCode::BAD_REQUEST, MALFORMED).await;
    };
    let Some(verified) = recovery::verify(&state.pool, &form.username, &phrase).await? else {
        return refuse(StatusCode::UNAUTHORIZED, REFUSED).await;
    };
    #[cfg(test)]
    if let Some(barrier) = state.recovery_reset_barrier.get() {
        barrier.wait().await;
    }
    if !recovery::reset_password(&state.pool, verified, &form.new_password).await? {
        return refuse(StatusCode::UNAUTHORIZED, REFUSED).await;
    }
    Ok(Redirect::to("/login?reset=1").into_response())
}
