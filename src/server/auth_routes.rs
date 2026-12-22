//! Auth routes for the server subsystem.

use super::multipart::read_form_text;
use super::settings::settings_profile;
use super::*;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/login", get(login_form).post(login))
        .route("/register", get(register_form).post(register))
        .route("/onboarding", get(onboarding).post(onboarding_update))
        .route("/logout", post(logout))
}

#[derive(Deserialize)]
pub(super) struct LoginQuery {
    reset: Option<String>,
}

pub(super) async fn login_form(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LoginQuery>,
) -> Html<String> {
    let notice = if query.reset.as_deref() == Some("1") {
        render::notice(
            "success",
            "If you just reset your password, log in with the new one. You are signed out everywhere, and your recovery phrase has been used. Create a new phrase in Settings.",
        )
    } else {
        String::new()
    };
    let body = format!("{notice}{}", render::login_form("", None));
    let context = layout_context(&state, None).await.unwrap_or_default();
    Html(render::layout_with_context(
        None,
        None,
        "Login",
        &body,
        &state.settings.site.name,
        &context,
    ))
}

/// Identifies who a password or recovery attempt is counted against. Onion
/// visitors have no usable address, so they share a budget per username. Both
/// forms stay in memory: see the prefixes in `rate_limit`.
pub(super) fn credential_actor(
    security: csrf::RequestSecurity,
    peer: SocketAddr,
    username: &str,
) -> String {
    if security.onion {
        format!(
            "tor-login:{}",
            auth::hash_token(&username.trim().to_ascii_lowercase())
        )
    } else {
        ip_actor(SocketAddr::new(
            security.client_ip.unwrap_or_else(|| peer.ip()),
            peer.port(),
        ))
    }
}

pub(super) async fn login(
    State(state): State<Arc<AppState>>,
    Extension(security): Extension<csrf::RequestSecurity>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Form(form): Form<AuthForm>,
) -> AppResult<Response> {
    let attempts = rate_limit::Limit::new(
        rate_limit::Scope::FailedLogin,
        credential_actor(security, addr, &form.username),
        state.settings.moderation.failed_login_attempts_per_15m,
    )
    .preflight(&state.pool)
    .await?;
    let session = match auth::login(&state.pool, &form.username, &form.password).await? {
        Ok(session) => session,
        Err(failure) => {
            let message = match failure {
                auth::LoginFailure::NoAccount => "No account with that username.",
                auth::LoginFailure::InvalidPassword => "The password is incorrect.",
                auth::LoginFailure::UnavailableAccount => "This account cannot log in.",
            };
            rate_limit::record(&state.pool, attempts.scope, &attempts.actor).await?;
            return auth_form_response(&state, &form.username, message).await;
        }
    };
    let mut response = Redirect::to("/home").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&auth::set_session_cookie(&session, security.secure_cookie))
            .map_err(|err| AppError::BadRequest(err.to_string()))?,
    );
    Ok(response)
}

pub(super) async fn register_form(State(state): State<Arc<AppState>>) -> AppResult<Html<String>> {
    if !state.settings.accounts.registration_enabled {
        return Err(AppError::Forbidden);
    }
    let instance = instance::load(&state.pool).await?;
    let body = if instance.maintenance_mode {
        format!(
            r#"<section class="panel form-card auth-panel" data-testid="form-card"><h1>Registration is currently closed.</h1>{}</section>"#,
            render::notice(
                "info",
                instance
                    .maintenance_notice()
                    .unwrap_or(instance::DEFAULT_MAINTENANCE_MESSAGE)
            )
        )
    } else {
        register_form_body(&state, "", None).await?
    };
    Ok(Html(
        page_layout(&state, None, None, "Register", &body).await?,
    ))
}

pub(super) async fn register(
    State(state): State<Arc<AppState>>,
    Extension(security): Extension<csrf::RequestSecurity>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Form(form): Form<RegisterForm>,
) -> AppResult<Response> {
    let addr = SocketAddr::new(security.client_ip.unwrap_or_else(|| addr.ip()), addr.port());
    if !state.settings.accounts.registration_enabled {
        return Err(AppError::Forbidden);
    }
    if instance::load(&state.pool).await?.maintenance_mode {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Html(render::maintenance_page(
                &state.settings.site.name,
                instance::DEFAULT_MAINTENANCE_MESSAGE,
            )),
        )
            .into_response());
    }
    let confirmation_error = match form.confirm_password.as_deref() {
        None => Some("Enter your password again to confirm it."),
        Some(confirmation) if form.password != confirmation => {
            Some("The passwords do not match. Enter the same password in both fields.")
        }
        Some(_) => None,
    };
    if let Some(message) = confirmation_error {
        return register_form_response(&state, &form.username, message).await;
    }
    rate_limit::Limit::new(
        rate_limit::Scope::Registration,
        ip_actor(addr),
        state.settings.moderation.account_creations_per_ip_per_day,
    )
    .check_and_record(&state.pool)
    .await?;
    if state.settings.accounts.registration_captcha_enabled
        && let Err(err) = state
            .registration_captcha
            .validate(
                form.captcha_token.as_deref(),
                form.captcha_answer.as_deref(),
            )
            .await
    {
        return register_form_response(&state, &form.username, err.message()).await;
    }
    let user_id = match auth::register_user(
        &state.pool,
        &state.settings,
        &form.username,
        &form.password,
        false,
    )
    .await
    {
        Ok(user_id) => user_id,
        Err(err) => {
            let message = err.to_string();
            if message == auth::USERNAME_TAKEN_MESSAGE {
                return register_form_response(
                    &state,
                    &form.username,
                    "That username is already taken. Choose a different username.",
                )
                .await;
            }
            if message == "password is too short"
                || message == "password contains control characters"
            {
                return register_form_response(&state, &form.username, &message).await;
            }
            return Err(AppError::BadRequest(message));
        }
    };
    let session = auth::create_session(&state.pool, user_id).await?;
    let mut response = Redirect::to("/onboarding").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&auth::set_session_cookie(&session, security.secure_cookie))
            .map_err(|err| AppError::BadRequest(err.to_string()))?,
    );
    Ok(response)
}

async fn auth_form_response(
    state: &AppState,
    username: &str,
    message: &str,
) -> AppResult<Response> {
    let body = render::login_form(username, Some(message));
    Ok((
        StatusCode::UNAUTHORIZED,
        Html(page_layout(state, None, None, "Login", &body).await?),
    )
        .into_response())
}

async fn register_form_response(
    state: &AppState,
    username: &str,
    message: &str,
) -> AppResult<Response> {
    let body = register_form_body(state, username, Some(message)).await?;
    Ok((
        StatusCode::BAD_REQUEST,
        Html(page_layout(state, None, None, "Register", &body).await?),
    )
        .into_response())
}

async fn register_form_body(
    state: &AppState,
    username: &str,
    message: Option<&str>,
) -> AppResult<String> {
    let captcha = if state.settings.accounts.registration_captcha_enabled {
        Some(state.registration_captcha.create_challenge().await?)
    } else {
        None
    };
    Ok(render::register_form(
        username,
        message,
        state.settings.accounts.min_password_length,
        captcha.as_ref(),
    ))
}

pub(super) async fn onboarding(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    if onboarding_completed(&state.pool, user.id).await? {
        return Ok(Redirect::to("/home").into_response());
    }
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    Ok(Html(onboarding_page(&state, &user, &csrf).await?).into_response())
}

pub(super) async fn onboarding_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    let mut form = parse_onboarding_update(&state, &headers, user.id, multipart).await?;
    if let Err(err) = validate_csrf(&state.pool, &headers, &form.csrf_token).await {
        cleanup_onboarding_uploads(&state, &form).await;
        return Err(err);
    }
    if form.intent == "skip" {
        cleanup_onboarding_uploads(&state, &form).await;
        mark_onboarding_complete(&state.pool, user.id).await?;
        return Ok(Redirect::to("/home").into_response());
    }
    if form.intent != "save" {
        cleanup_onboarding_uploads(&state, &form).await;
        return onboarding_response(
            &state,
            &user,
            &headers,
            StatusCode::BAD_REQUEST,
            "Unknown onboarding action.",
        )
        .await;
    }
    if let Err(err) =
        crate::validation::validate_profile_text(&form.display_name, &form.bio, &state.settings)
    {
        cleanup_onboarding_uploads(&state, &form).await;
        return onboarding_response(
            &state,
            &user,
            &headers,
            StatusCode::BAD_REQUEST,
            &err.to_string(),
        )
        .await;
    }
    let follow_user_ids = dedup_user_ids(form.follow_user_ids, user.id);
    let follow_user_ids = social::active_follow_targets(&state.pool, &follow_user_ids).await?;
    let display_name = form.display_name.trim().to_owned();
    let bio = form.bio.trim().to_owned();
    let user_id = user.id;
    let picture = form.profile_picture_media_id.map_or(
        media::ProfileMediaChange::Keep,
        media::ProfileMediaChange::Set,
    );
    let previous = state.pool.call(move |conn| {
        let tx = conn.transaction()?;
        let changed = tx.execute("UPDATE users SET display_name = ?, bio = ?, onboarding_completed_at = COALESCE(onboarding_completed_at, CURRENT_TIMESTAMP), updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_deleted = 0", params![display_name, bio, user_id])?;
        anyhow::ensure!(changed == 1, "account not found");
        let previous = media::apply_profile_media_changes(&tx, user_id, &[(media::ProfileMediaSlot::Picture, picture)])?;
        for followed_id in follow_user_ids { social::follow_in_transaction(&tx, user_id, followed_id)?; }
        tx.commit()?;
        Ok(previous)
    }).await?;
    media::cleanup_replaced_profile_media(&state.pool, &state.paths, previous).await;
    form.pending_uploads.commit();
    Ok(Redirect::to("/home").into_response())
}

pub(super) async fn cleanup_onboarding_uploads(state: &AppState, form: &ParsedOnboardingUpdate) {
    if let Some(media_id) = form.profile_picture_media_id
        && let Err(error) = media::delete_media(&state.pool, &state.paths, media_id).await
    {
        tracing::warn!(
            media_id,
            error = %error,
            "failed to clean up rejected onboarding profile picture"
        );
    }
}

pub(super) async fn onboarding_response(
    state: &AppState,
    user: &CurrentUser,
    headers: &HeaderMap,
    status: StatusCode,
    message: &str,
) -> AppResult<Response> {
    let csrf = form_csrf(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let body = format!(
        "{}{}",
        render::notice("error", message),
        onboarding_page_body(state, user, &csrf).await?
    );
    Ok((
        status,
        Html(page_layout(state, Some(user), Some(&csrf), "Onboarding", &body).await?),
    )
        .into_response())
}

pub(super) async fn onboarding_page(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
) -> AppResult<String> {
    let body = onboarding_page_body(state, user, csrf).await?;
    page_layout(state, Some(user), Some(csrf), "Onboarding", &body).await
}

pub(super) async fn onboarding_page_body(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
) -> AppResult<String> {
    let profile = settings_profile(&state.pool, user.id).await?;
    let suggestions = social::onboarding_suggestions(&state.pool, user.id, 6).await?;
    Ok(render::onboarding_page(render::OnboardingPage {
        csrf,
        display_name: &profile.display_name,
        bio: &profile.bio,
        picture_path: profile.picture_path.as_deref(),
        suggestions: &suggestions,
        allow_profile_pictures: state.settings.accounts.allow_profile_pictures,
        max_display_name_len: state.settings.accounts.max_display_name_len,
        max_bio_len: state.settings.accounts.max_bio_len,
    }))
}

pub(super) async fn parse_onboarding_update(
    state: &AppState,
    headers: &HeaderMap,
    user_id: i64,
    mut multipart: Multipart,
) -> AppResult<ParsedOnboardingUpdate> {
    let mut form = ParsedOnboardingUpdate {
        pending_uploads: media::PendingUploads::new(&state.pool, &state.paths),
        csrf_token: String::new(),
        intent: "save".to_owned(),
        display_name: String::new(),
        bio: String::new(),
        profile_picture_media_id: None,
        follow_user_ids: Vec::new(),
    };
    let mut csrf_seen = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?
    {
        let Some(name) = field.name() else {
            continue;
        };
        match name {
            "csrf" => {
                if csrf_seen {
                    return Err(AppError::Csrf);
                }
                csrf_seen = true;
                form.csrf_token = read_form_text(field).await?;
                validate_csrf(&state.pool, headers, &form.csrf_token).await?;
            }
            "intent" => {
                form.intent = read_form_text(field).await?;
            }
            "display_name" => {
                form.display_name = read_form_text(field).await?;
            }
            "bio" => {
                form.bio = read_form_text(field).await?;
            }
            "follow_user_id" => {
                if form.follow_user_ids.len() >= 100 {
                    return Err(AppError::BadRequest(
                        "Choose at most 100 follow suggestions.".to_owned(),
                    ));
                }
                let value = read_form_text(field).await?;
                form.follow_user_ids
                    .push(value.trim().parse::<i64>().map_err(|_parse_err| {
                        AppError::BadRequest("follow suggestion is invalid".to_owned())
                    })?);
            }
            "profile_picture" if field.file_name().is_some() => {
                if form.profile_picture_media_id.is_some() {
                    return Err(AppError::BadRequest(
                        "choose only one profile picture".to_owned(),
                    ));
                }
                validate_csrf(&state.pool, headers, &form.csrf_token).await?;
                if !state.settings.accounts.allow_profile_pictures {
                    return Err(AppError::Forbidden);
                }
                if field.file_name().is_none_or(|name| name.trim().is_empty()) {
                    continue;
                }
                form.profile_picture_media_id = Some(
                    media::save_profile_picture_upload(
                        &state.pool,
                        &state.settings,
                        &state.paths,
                        &state.ffmpeg,
                        user_id,
                        field,
                    )
                    .await
                    .map_err(|err| AppError::BadRequest(err.to_string()))?,
                );
                if let Some(id) = form.profile_picture_media_id {
                    form.pending_uploads.track(id);
                }
            }
            _ => {}
        }
    }
    Ok(form)
}

pub(super) async fn mark_onboarding_complete(pool: &SqlitePool, user_id: i64) -> AppResult<()> {
    pool.call(move |conn| {
        conn.execute(
            "UPDATE users SET onboarding_completed_at = COALESCE(onboarding_completed_at, CURRENT_TIMESTAMP), updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_deleted = 0",
            [user_id],
        )?;
        Ok(())
    })
    .await?;
    Ok(())
}

pub(super) async fn onboarding_completed(pool: &SqlitePool, user_id: i64) -> AppResult<bool> {
    Ok(pool
        .call(move |conn| {
            conn.query_row(
                "SELECT onboarding_completed_at IS NOT NULL FROM users WHERE id = ? AND is_deleted = 0",
                [user_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|value| value.unwrap_or(0) != 0)
            .map_err(Into::into)
        })
        .await?)
}

pub(super) fn dedup_user_ids(ids: Vec<i64>, current_user_id: i64) -> Vec<i64> {
    let mut deduped = Vec::new();
    for id in ids {
        if id == current_user_id || deduped.contains(&id) {
            continue;
        }
        deduped.push(id);
    }
    deduped
}

pub(super) async fn logout(
    State(state): State<Arc<AppState>>,
    Extension(security): Extension<csrf::RequestSecurity>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    if let Some(token) = auth::session_cookie(&headers) {
        auth::revoke_session(&state.pool, &token).await?;
    }
    let mut response = Redirect::to("/home").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&auth::clear_session_cookie(security.secure_cookie))
            .map_err(|err| AppError::BadRequest(err.to_string()))?,
    );
    Ok(response)
}
