//! Settings for the server subsystem.

use super::*;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/users/{id}/mute", post(mute))
        .route("/users/{id}/unmute", post(unmute))
        .route("/settings", get(settings_form).post(settings_update))
        .route("/settings/muted-words", post(add_muted_word))
        .route("/settings/muted-words/{id}/remove", post(remove_muted_word))
        .route(
            "/settings/password",
            get(password_change_page).post(change_password),
        )
        .route("/settings/username", post(change_username))
        .route("/settings/delete/cancel", post(cancel_deletion))
        .route("/settings/delete", get(delete_account_warning))
        .route("/settings/delete/prepare", post(prepare_delete_account))
        .route(
            "/settings/delete/confirm",
            // Old bookmarks and safe navigation show the initial warning;
            // only the token-protected preparation POST may replace an intent.
            get(delete_account_warning).post(delete_account_final),
        )
        .route("/account-deleted", get(account_deleted))
}

mod profile_upload;
use profile_upload::{cleanup_profile_uploads, parse_profile_update};

#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent form checkboxes may be submitted in any combination."
)]
struct ParsedProfileUpdate {
    pending_uploads: media::PendingUploads,
    csrf_token: String,
    display_name: String,
    bio: String,
    location: String,
    website: String,
    delete_profile_picture: bool,
    delete_banner: bool,
    nsfw_blur_enabled: bool,
    liked_posts_public: bool,
    follow_approval_required: bool,
    profile_picture_media_id: Option<i64>,
    banner_media_id: Option<i64>,
}

#[derive(Clone, Copy)]
pub(super) enum SettingsSave {
    Profile,
    Unblocked,
    Unmuted,
    MutedWord,
    MutedWordRemoved,
    Password,
    Username,
    DeleteRequested,
    DeleteCancelled,
    RecoveryDisabled,
}

impl SettingsSave {
    const fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Profile => ("profile", "profile-save", "Profile settings saved."),
            Self::Unblocked => ("unblocked", "blocked-users", "Account unblocked."),
            Self::Unmuted => ("unmuted", "muted-users", "Account unmuted."),
            Self::MutedWord => ("muted-word", "muted-words", "Muted word saved."),
            Self::MutedWordRemoved => ("muted-word-removed", "muted-words", "Muted word removed."),
            Self::Password => ("password", "password", "Password changed."),
            Self::Username => ("username", "username", "Username changed."),
            Self::DeleteRequested => (
                "delete-requested",
                "delete-account",
                "Account deletion requested. You can cancel it until the deadline.",
            ),
            Self::DeleteCancelled => (
                "delete-cancelled",
                "delete-account",
                "Account deletion cancelled.",
            ),
            Self::RecoveryDisabled => (
                "recovery-disabled",
                "recovery-phrase",
                "Recovery turned off. Your phrase no longer works.",
            ),
        }
    }

    fn from_query(key: Option<&str>) -> Option<Self> {
        [
            Self::Profile,
            Self::Unblocked,
            Self::Unmuted,
            Self::MutedWord,
            Self::MutedWordRemoved,
            Self::Password,
            Self::Username,
            Self::DeleteRequested,
            Self::DeleteCancelled,
            Self::RecoveryDisabled,
        ]
        .into_iter()
        .find(|save| Some(save.details().0) == key)
    }

    pub(super) fn redirect(self) -> Response {
        let (key, section, _) = self.details();
        Redirect::to(&format!("/settings?saved={key}#{section}")).into_response()
    }
}

/// Username change form plus the account's recorded previous handles.
pub(super) fn settings_username_panel(
    username: &str,
    history: &[identity::UsernameHistoryEntry],
    csrf: &str,
    confirmation: &str,
) -> String {
    let history_html = if history.is_empty() {
        r#"<p class="username-history">No previous usernames.</p>"#.to_owned()
    } else {
        let rows = history.iter().fold(String::new(), |mut html, entry| {
            let _ = write!(
                html,
                r#"<li>@{} <span class="muted">changed {}</span></li>"#,
                html_escape::encode_text(&entry.username),
                html_escape::encode_text(&entry.changed_at)
            );
            html
        });
        format!(
            r#"<h3>Previous usernames</h3><p class="username-history">Handles you used before stay reserved so nobody else can claim them. You can always switch back to one of them.</p><ul class="username-history-list">{rows}</ul>"#
        )
    };
    format!(
        r#"<section class="panel settings-card" id="username" data-testid="settings-card"><h2>Username</h2>{confirmation}<p class="settings-section-help">Your public @handle is used in profile links and mentions.</p><form method="post" action="/settings/username" class="settings-password-form"><input type="hidden" name="csrf" value="{csrf}"><label for="new_username">New username</label><input id="new_username" name="new_username" value="{username}" autocomplete="username" required><label for="username_password">Current password</label><div class="password-control"><input id="username_password" name="password" type="password" autocomplete="current-password" required><button type="button" class="password-toggle" data-password-toggle="username_password" aria-label="Show password">Show</button></div><div class="settings-form-actions"><button type="submit">Change username</button></div></form>{history_html}</section>"#,
        csrf = html_escape::encode_double_quoted_attribute(csrf),
        username = html_escape::encode_double_quoted_attribute(username),
    )
}

/// Export and import entry points for portable account archives.
pub(super) fn settings_account_data_panel() -> String {
    r#"<section class="panel settings-card" id="account-data" data-testid="settings-card"><h2>Account data</h2><p class="settings-section-help">Export your posts, profile, media, follows, and settings as a portable archive, or import an archive exported from another RustPost instance.</p><p class="actions"><a class="button-link" href="/settings/export">Export account archive</a> <a class="button-link" href="/settings/import">Import account archive</a></p><p class="muted">Archives never include your password, sessions, tokens, or administrator access.</p></section>"#
        .to_owned()
}

/// Danger panel for requesting or cancelling account deletion.
pub(super) fn settings_delete_panel(
    deletion: Option<&account::DeletionRequest>,
    csrf: &str,
    confirmation: &str,
) -> String {
    deletion.map_or_else(
        || {
            format!(r#"<section class="panel settings-card danger-panel" id="delete-account" data-testid="settings-card"><h2>Delete account</h2>{confirmation}<p>Deleting your account starts a countdown before permanent removal.</p><p class="settings-danger-action"><a class="button-link danger-link" href="/settings/delete">Start delete account flow</a></p></section>"#)
        },
        |deletion| {
            format!(
                r#"<section class="panel settings-card danger-panel" id="delete-account" data-testid="settings-card"><h2>Delete account</h2>{confirmation}<p data-testid="deletion-deadline">This account is scheduled for permanent deletion on {}.</p><p>You can cancel the deletion until then. Until it completes, this account keeps your posts but cannot publish or change account data.</p><form method="post" action="/settings/delete/cancel"><input type="hidden" name="csrf" value="{}"><button type="submit">Cancel deletion</button></form></section>"#,
                html_escape::encode_text(&deletion.scheduled_at),
                html_escape::encode_double_quoted_attribute(csrf),
            )
        },
    )
}

pub(super) async fn settings_profile(
    pool: &SqlitePool,
    user_id: i64,
) -> AppResult<render::SettingsProfile> {
    pool.call(move |conn| {
        Ok(conn
            .query_row(
                r"
        SELECT u.display_name, u.bio, u.location, u.website, u.nsfw_blur_enabled,
          u.liked_posts_public, u.follow_approval_required,
          pic.public_path AS profile_picture_path,
          banner.public_path AS banner_path
        FROM users u
        LEFT JOIN media pic ON pic.id = u.profile_picture_media_id
        LEFT JOIN media banner ON banner.id = u.banner_media_id
        WHERE u.id = ?
        ",
                [user_id],
                |row| {
                    Ok(render::SettingsProfile {
                        display_name: row.get(0)?,
                        bio: row.get(1)?,
                        location: row.get(2)?,
                        website: row.get(3)?,
                        nsfw_blur_enabled: row.get::<_, i64>(4)? != 0,
                        liked_posts_public: row.get::<_, i64>(5)? != 0,
                        follow_approval_required: row.get::<_, i64>(6)? != 0,
                        picture_path: row.get(7)?,
                        banner_path: row.get(8)?,
                    })
                },
            )
            .optional()?)
    })
    .await?
    .ok_or(AppError::Unauthorized)
}

pub(super) fn settings_user_list(
    users: &[(i64, String, String)],
    action_suffix: &str,
    csrf: &str,
    label: &str,
    empty_title: &str,
    empty_message: &str,
) -> String {
    if users.is_empty() {
        return render::compact_empty_state(empty_title, empty_message);
    }
    let rows = users
        .iter()
        .fold(String::new(), |mut html, (id, username, display_name)| {
            let _ = write!(
                html,
                r#"<li><span><strong>{}</strong> <span class="muted">@{}</span></span>{}</li>"#,
                html_escape::encode_text(display_name),
                html_escape::encode_text(username),
                small_form(&format!("/users/{id}{action_suffix}"), csrf, label, label,)
            );
            html
        });
    format!(r#"<ul class="settings-item-list">{rows}</ul>"#)
}

pub(super) fn settings_muted_word_list(words: &[social::MutedWord], csrf: &str) -> String {
    if words.is_empty() {
        return render::compact_empty_state(
            "No muted words",
            "Posts containing muted words will be hidden.",
        );
    }
    let rows = words.iter().fold(String::new(), |mut html, word| {
        let _ = write!(
            html,
            r"<li><span>{}</span>{}</li>",
            html_escape::encode_text(&word.term),
            small_form(
                &format!("/settings/muted-words/{}/remove", word.id),
                csrf,
                "Remove",
                "Remove muted word",
            )
        );
        html
    });
    format!(r#"<ul class="settings-item-list">{rows}</ul>"#)
}

pub(super) fn validate_profile_location(location: &str) -> AppResult<()> {
    if location.chars().count() > 100 {
        return Err(AppError::BadRequest("location is too long".to_owned()));
    }
    if location.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "location contains unsupported control characters".to_owned(),
        ));
    }
    Ok(())
}

pub(super) fn validate_profile_website(website: &str) -> AppResult<()> {
    let website = website.trim();
    if website.is_empty() {
        return Ok(());
    }
    if website.chars().count() > 2_048 {
        return Err(AppError::BadRequest("website URL is too long".to_owned()));
    }
    if website.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "website URL contains unsupported control characters".to_owned(),
        ));
    }
    if !crate::validation::is_safe_profile_website_url(website) {
        return Err(AppError::BadRequest(
            "website URL must start with http:// or https://".to_owned(),
        ));
    }
    Ok(())
}

pub(super) async fn mute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::mute(&state.pool, user.id, id)
        .await
        .map_err(|err| {
            tracing::warn!(muter_id = user.id, muted_id = id, error = %err, "mute rejected");
            AppError::BadRequest(err.to_string())
        })?;
    Ok(Redirect::to(&account_action_return(&state.pool, &headers, id).await?).into_response())
}

pub(super) async fn unmute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::unmute(&state.pool, user.id, id).await?;
    Ok(SettingsSave::Unmuted.redirect())
}

pub(super) async fn settings_form(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SettingsQuery>,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let saved = SettingsSave::from_query(query.saved.as_deref());
    Ok(Html(
        settings_page(&state, &user, &csrf, saved, None).await?,
    ))
}

pub(super) async fn settings_page(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
    saved: Option<SettingsSave>,
    notice: Option<(&str, &str)>,
) -> AppResult<String> {
    let profile = settings_profile(&state.pool, user.id).await?;
    let blocked = social::blocked_users(&state.pool, user.id).await?;
    let muted = social::muted_users(&state.pool, user.id).await?;
    let muted_words = social::muted_words(&state.pool, user.id).await?;
    let username_history = identity::username_history(&state.pool, user.id).await?;
    let deletion = account::deletion_status(&state.pool, user.id).await?;
    let enrollment = crate::recovery::enrollment(&state.pool, user.id).await?;
    let confirmation = |section| {
        saved.map_or_else(String::new, |save| {
            let (_, target, message) = save.details();
            if target == section {
                render::notice("success", message)
            } else {
                String::new()
            }
        })
    };
    let username_panel = settings_username_panel(
        &user.username,
        &username_history,
        csrf,
        &confirmation("username"),
    );
    let recovery_panel =
        render::recovery_settings_panel(enrollment.as_ref(), &confirmation("recovery-phrase"));
    let delete_panel =
        settings_delete_panel(deletion.as_ref(), csrf, &confirmation("delete-account"));
    let profile_confirmation = confirmation("profile-save");
    let blocked_confirmation = confirmation("blocked-users");
    let muted_confirmation = confirmation("muted-users");
    let word_confirmation = confirmation("muted-words");
    let mut password_confirmation = confirmation("password");
    if matches!(saved, Some(SettingsSave::Password)) && enrollment.is_some() {
        password_confirmation.push_str(render::RECOVERY_STILL_ON);
    }
    let notice_html =
        notice.map_or_else(String::new, |(kind, message)| render::notice(kind, message));
    let password_hint = if state.settings.accounts.min_password_length == 0 {
        "No minimum password length is currently required.".to_owned()
    } else {
        format!(
            "Password must be at least {} characters.",
            state.settings.accounts.min_password_length
        )
    };
    let new_password_attrs = render::password_length_attrs(
        state.settings.accounts.min_password_length,
        "new-password-requirement",
    );
    let confirm_new_password_attrs = render::password_length_attrs(
        state.settings.accounts.min_password_length,
        "confirm-new-password-requirement",
    );
    let profile_editor = render::profile_editor(
        &profile,
        csrf,
        &profile_confirmation,
        state.settings.accounts.allow_profile_pictures,
        state.settings.accounts.allow_profile_banners,
    );
    let body = format!(
        r#"{notice_html}{profile_editor}<div class="settings-grid"><section class="panel settings-card compact-panel settings-list-panel" id="blocked-users" data-testid="settings-card"><h2>Blocked users</h2>{blocked_confirmation}<p class="settings-section-help">Blocked accounts cannot follow or interact with you.</p>{}</section><section class="panel settings-card compact-panel settings-list-panel" id="muted-users" data-testid="settings-card"><h2>Muted users</h2>{muted_confirmation}<p class="settings-section-help">Muted accounts stay hidden from your views.</p>{}</section></div><section class="panel settings-card compact-panel settings-list-panel" id="muted-words" data-testid="settings-card"><h2>Muted words</h2>{word_confirmation}<p class="settings-section-help">Hide posts containing specific words or phrases.</p><form method="post" action="/settings/muted-words" class="inline-settings-form"><input type="hidden" name="csrf" value="{}"><label class="sr-only" for="muted-word">Word or phrase to mute</label><input id="muted-word" name="term" placeholder="Word or phrase" required><button type="submit">Add muted word</button></form>{}</section><section class="panel settings-card compact-panel settings-security-panel" id="password" data-testid="settings-card"><h2>Change password</h2>{password_confirmation}<p class="settings-section-help">Update the password used to sign in to this account.</p><form method="post" action="/settings/password" class="settings-password-form"><input type="hidden" name="csrf" value="{}"><label for="current_password">Current password</label><div class="password-control"><input id="current_password" name="current_password" type="password" autocomplete="current-password"><button type="button" class="password-toggle" data-password-toggle="current_password" aria-label="Show current password">Show</button></div><label for="new_password">New password</label><p class="field-help" id="new-password-requirement">{}</p><div class="password-control"><input id="new_password" name="new_password" type="password" autocomplete="new-password"{}><button type="button" class="password-toggle" data-password-toggle="new_password" aria-label="Show new password">Show</button></div><label for="confirm_new_password">Confirm new password</label><p class="field-help" id="confirm-new-password-requirement">{}</p><div class="password-control"><input id="confirm_new_password" name="confirm_new_password" type="password" autocomplete="new-password"{}><button type="button" class="password-toggle" data-password-toggle="confirm_new_password" aria-label="Show new password confirmation">Show</button></div><div class="settings-form-actions"><button type="submit">Change password</button></div></form></section>{recovery_panel}{username_panel}{account_data_panel}{delete_panel}"#,
        settings_user_list(
            &blocked,
            "/unblock",
            csrf,
            "Unblock",
            "No blocked users",
            "Blocked accounts will appear here."
        ),
        settings_user_list(
            &muted,
            "/unmute",
            csrf,
            "Unmute",
            "No muted users",
            "Muted accounts will appear here."
        ),
        html_escape::encode_double_quoted_attribute(&csrf),
        settings_muted_word_list(&muted_words, csrf),
        html_escape::encode_double_quoted_attribute(&csrf),
        html_escape::encode_text(&password_hint),
        new_password_attrs,
        html_escape::encode_text(&password_hint),
        confirm_new_password_attrs,
        recovery_panel = recovery_panel,
        username_panel = username_panel,
        account_data_panel = settings_account_data_panel(),
        delete_panel = delete_panel,
    );
    page_layout(state, Some(user), Some(csrf), "Settings", &body).await
}

pub(super) async fn settings_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;

    let mut form = parse_profile_update(&state, &headers, user.id, multipart).await?;
    let outcome = apply_profile_update(&state, &headers, &user, &form).await;
    if outcome.is_err() {
        cleanup_profile_uploads(&state, &form).await;
    }
    if outcome.is_ok() {
        form.pending_uploads.commit();
    }
    outcome
}

async fn apply_profile_update(
    state: &AppState,
    headers: &HeaderMap,
    user: &CurrentUser,
    form: &ParsedProfileUpdate,
) -> AppResult<Response> {
    validate_csrf(&state.pool, headers, &form.csrf_token).await?;
    crate::validation::validate_profile_text(&form.display_name, &form.bio, &state.settings)?;
    validate_profile_location(&form.location)?;
    validate_profile_website(&form.website)?;
    let display_name = form.display_name.trim().to_owned();
    let bio = form.bio.trim().to_owned();
    let location = form.location.trim().to_owned();
    let website = form.website.trim().to_owned();
    let nsfw_blur_enabled = i64::from(form.nsfw_blur_enabled);
    let liked_posts_public = i64::from(form.liked_posts_public);
    let follow_approval_required = i64::from(form.follow_approval_required);
    let user_id = user.id;
    let change = |uploaded: Option<i64>, deleted: bool| {
        uploaded.map_or_else(
            || {
                if deleted {
                    media::ProfileMediaChange::Clear
                } else {
                    media::ProfileMediaChange::Keep
                }
            },
            media::ProfileMediaChange::Set,
        )
    };
    let picture = change(form.profile_picture_media_id, form.delete_profile_picture);
    let banner = change(form.banner_media_id, form.delete_banner);
    let previous = state
        .pool
        .call(move |conn| {
            let tx = conn.transaction()?;
            let changed = tx.execute(
                "UPDATE users SET display_name = ?, bio = ?, location = ?, website = ?, nsfw_blur_enabled = ?, liked_posts_public = ?, follow_approval_required = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_deleted = 0",
                params![
                    display_name,
                    bio,
                    location,
                    website,
                    nsfw_blur_enabled,
                    liked_posts_public,
                    follow_approval_required,
                    user_id
                ],
            )?;
            anyhow::ensure!(changed == 1, "account not found");
            let previous = media::apply_profile_media_changes(&tx, user_id, &[(media::ProfileMediaSlot::Picture, picture), (media::ProfileMediaSlot::Banner, banner)])?;
            tx.commit()?;
            Ok(previous)
        }).await?;
    media::cleanup_replaced_profile_media(&state.pool, &state.paths, previous).await;
    Ok(SettingsSave::Profile.redirect())
}

pub(super) async fn add_muted_word(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<MutedWordForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    match social::add_muted_word(&state.pool, user.id, &form.term).await {
        Ok(()) => Ok(SettingsSave::MutedWord.redirect()),
        Err(err) => {
            settings_response(
                &state,
                &user,
                &headers,
                StatusCode::BAD_REQUEST,
                "error",
                &err.to_string(),
            )
            .await
        }
    }
}

pub(super) async fn remove_muted_word(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::remove_muted_word(&state.pool, user.id, id).await?;
    Ok(SettingsSave::MutedWordRemoved.redirect())
}

pub(super) async fn change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<PasswordChangeForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let current_session_token = auth::session_cookie(&headers);
    match auth::change_password(
        &state.pool,
        &state.settings,
        user.id,
        &form.current_password,
        &form.new_password,
        &form.confirm_new_password,
        current_session_token.as_deref(),
    )
    .await
    {
        Ok(()) => Ok(SettingsSave::Password.redirect()),
        Err(err) => {
            password_response(
                &state,
                &user,
                &headers,
                StatusCode::BAD_REQUEST,
                "error",
                &err.to_string(),
            )
            .await
        }
    }
}

/// Renders password-change failures on the restricted page while a forced
/// reset is active, and on the full settings page otherwise.
pub(super) async fn password_response(
    state: &AppState,
    user: &CurrentUser,
    headers: &HeaderMap,
    status: StatusCode,
    kind: &'static str,
    message: &str,
) -> AppResult<Response> {
    if user.must_change_password {
        let csrf = form_csrf(state, headers)
            .await?
            .ok_or(AppError::Unauthorized)?;
        return Ok((
            status,
            Html(password_change_page_html(
                state,
                user,
                &csrf,
                Some((kind, message)),
            )),
        )
            .into_response());
    }
    settings_response(state, user, headers, status, kind, message).await
}

pub(super) async fn settings_response(
    state: &AppState,
    user: &CurrentUser,
    headers: &HeaderMap,
    status: StatusCode,
    kind: &'static str,
    message: &str,
) -> AppResult<Response> {
    let csrf = form_csrf(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    Ok((
        status,
        Html(settings_page(state, user, &csrf, None, Some((kind, message))).await?),
    )
        .into_response())
}

pub(super) async fn delete_account_warning(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let deletion = account::deletion_status(&state.pool, user.id).await?;
    let body = deletion.map_or_else(
        || render_delete_account_warning(state.settings.accounts.deletion_grace_period_days, &csrf),
        |deletion| render_delete_account_pending(&deletion, &csrf),
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Delete account", &body).await?,
    ))
}

pub(super) async fn prepare_delete_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let delete_intent = create_delete_account_intent(&state, &headers, user.id).await?;
    let body = render_delete_account_final_warning(&csrf, &delete_intent, None);
    Ok(Html(
        page_layout(
            &state,
            Some(&user),
            Some(&csrf),
            "Confirm delete account",
            &body,
        )
        .await?,
    ))
}

pub(super) async fn delete_account_final(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<DeleteAccountPasswordForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    if !consume_delete_account_intent(
        &state,
        &headers,
        user.id,
        form.delete_intent.as_deref().unwrap_or_default(),
    )
    .await?
    {
        return delete_account_final_response(
            &state,
            &user,
            &headers,
            StatusCode::BAD_REQUEST,
            "Delete confirmation expired. Start the delete account flow again.",
        )
        .await;
    }
    if state.settings.accounts.deletion_grace_period_days > 0 {
        let password_ok = auth::verify_user_password(&state.pool, user.id, &form.password).await?;
        if !password_ok {
            return delete_account_final_response(
                &state,
                &user,
                &headers,
                StatusCode::UNAUTHORIZED,
                "Password is incorrect.",
            )
            .await;
        }
        return match account::request_deletion(&state.pool, &state.settings, user.id).await {
            Ok(_request) => Ok(SettingsSave::DeleteRequested.redirect()),
            Err(err) => {
                tracing::warn!(user_id = user.id, error = %err, "account deletion request failed");
                delete_account_final_response(
                    &state,
                    &user,
                    &headers,
                    StatusCode::BAD_REQUEST,
                    "Account deletion could not be scheduled. Try again later.",
                )
                .await
            }
        };
    }
    match account::delete_account(&state.pool, &state.paths, user.id, &form.password).await {
        Ok(_summary) => {
            let mut response = Redirect::to("/account-deleted").into_response();
            response.headers_mut().insert(
                header::SET_COOKIE,
                HeaderValue::from_str(&auth::clear_session_cookie(
                    state.settings.server.cookie_secure,
                ))
                .map_err(|err| AppError::BadRequest(err.to_string()))?,
            );
            Ok(response)
        }
        Err(account::DeleteAccountError::WrongPassword) => {
            delete_account_final_response(
                &state,
                &user,
                &headers,
                StatusCode::UNAUTHORIZED,
                "Password is incorrect.",
            )
            .await
        }
        Err(err) => {
            tracing::warn!(user_id = user.id, error = %err, "account deletion failed");
            delete_account_final_response(
                &state,
                &user,
                &headers,
                StatusCode::BAD_REQUEST,
                "Account deletion could not be completed. Review uploaded media paths and try again.",
            )
            .await
        }
    }
}

pub(super) async fn delete_account_final_response(
    state: &AppState,
    user: &CurrentUser,
    headers: &HeaderMap,
    status: StatusCode,
    message: &str,
) -> AppResult<Response> {
    let csrf = form_csrf(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let delete_intent = create_delete_account_intent(state, headers, user.id).await?;
    let body = render_delete_account_final_warning(&csrf, &delete_intent, Some(message));
    Ok((
        status,
        Html(
            page_layout(
                state,
                Some(user),
                Some(&csrf),
                "Confirm delete account",
                &body,
            )
            .await?,
        ),
    )
        .into_response())
}

pub(super) async fn create_delete_account_intent(
    state: &AppState,
    headers: &HeaderMap,
    user_id: i64,
) -> AppResult<String> {
    let token = auth::session_cookie(headers).ok_or(AppError::Forbidden)?;
    let token_hash = auth::hash_token(&token);
    let delete_intent = auth::secure_token();
    let delete_intent_hash = auth::hash_token(&delete_intent);
    let updated = state
        .pool
        .call(move |conn| {
            Ok(conn.execute(
                r"
                UPDATE sessions
                SET delete_account_token_hash = ?,
                    delete_account_token_expires_at = datetime('now', '+10 minutes')
                WHERE token_hash = ?
                  AND user_id = ?
                  AND revoked_at IS NULL
                  AND expires_at > CURRENT_TIMESTAMP
                ",
                params![delete_intent_hash, token_hash, user_id],
            )?)
        })
        .await
        .map_err(AppError::Anyhow)?;
    if updated != 1 {
        return Err(AppError::Forbidden);
    }
    Ok(delete_intent)
}

pub(super) async fn consume_delete_account_intent(
    state: &AppState,
    headers: &HeaderMap,
    user_id: i64,
    delete_intent: &str,
) -> AppResult<bool> {
    let Some(token) = auth::session_cookie(headers) else {
        return Ok(false);
    };
    if delete_intent.trim().is_empty() {
        return Ok(false);
    }
    let token_hash = auth::hash_token(&token);
    let delete_intent_hash = auth::hash_token(delete_intent);
    state
        .pool
        .call(move |conn| {
            Ok(conn.execute(
                r"
                UPDATE sessions
                SET delete_account_token_hash = NULL,
                    delete_account_token_expires_at = NULL
                WHERE token_hash = ?
                  AND user_id = ?
                  AND revoked_at IS NULL
                  AND expires_at > CURRENT_TIMESTAMP
                  AND delete_account_token_hash = ?
                  AND delete_account_token_expires_at > CURRENT_TIMESTAMP
                ",
                params![token_hash, user_id, delete_intent_hash],
            )? == 1)
        })
        .await
        .map_err(AppError::Anyhow)
}

pub(super) async fn account_deleted(State(state): State<Arc<AppState>>) -> AppResult<Html<String>> {
    let body = r#"<section class="panel"><h1>Account deleted</h1><p>Your account and its owned content have been removed.</p><p><a class="button-link" href="/login">Log in</a></p></section>"#;
    Ok(Html(
        page_layout(&state, None, None, "Account deleted", body).await?,
    ))
}

pub(super) fn render_delete_account_warning(grace_days: u64, csrf: &str) -> String {
    let grace = if grace_days == 0 {
        "With the current configuration the account is removed immediately after password confirmation."
            .to_owned()
    } else {
        format!(
            "After you confirm with your password, RustPost starts a {grace_days}-day countdown. You can cancel any time before the deadline; permanent removal happens after it."
        )
    };
    format!(
        r#"<section class="panel danger-panel delete-account-panel"><h1>Delete account</h1><p>Permanent removal deletes your profile, posts, reposts, likes, follows, blocks, mutes, bookmarks, sessions, and uploaded media owned by your account.</p><p>{}</p><div class="actions"><form method="post" action="/settings/delete/prepare"><input type="hidden" name="csrf" value="{}"><button class="danger" type="submit">Confirm delete account</button></form><a class="button-link" href="/settings">Cancel</a></div></section>"#,
        html_escape::encode_text(&grace),
        html_escape::encode_double_quoted_attribute(csrf),
    )
}

pub(super) fn render_delete_account_pending(
    deletion: &account::DeletionRequest,
    csrf: &str,
) -> String {
    format!(
        r#"<section class="panel danger-panel delete-account-panel" data-testid="deletion-pending"><h1>Deletion scheduled</h1><p>This account is scheduled for permanent deletion on <strong>{}</strong>.</p><p>Until then your posts stay visible, but publishing and account changes are disabled. You can cancel the deletion below.</p><form method="post" action="/settings/delete/cancel"><input type="hidden" name="csrf" value="{}"><button type="submit">Cancel deletion</button></form><p class="muted">Requested {}</p></section>"#,
        html_escape::encode_text(&deletion.scheduled_at),
        html_escape::encode_double_quoted_attribute(csrf),
        html_escape::encode_text(&deletion.requested_at),
    )
}

pub(super) fn render_delete_account_final_warning(
    csrf: &str,
    delete_intent: &str,
    error: Option<&str>,
) -> String {
    let notice = error.map_or_else(String::new, |message| render::notice("error", message));
    format!(
        r#"{notice}<section class="panel danger-panel delete-account-panel"><h1>Final warning</h1><p>Deleting your account cannot be undone. Enter your password to permanently delete this account.</p><form method="post" action="/settings/delete/confirm" class="settings-password-form"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="delete_intent" value="{}"><label for="delete_password">Password</label><div class="password-control"><input id="delete_password" name="password" type="password" autocomplete="current-password" required><button type="button" class="password-toggle" data-password-toggle="delete_password" aria-label="Show password">Show</button></div><div class="actions"><button class="danger" type="submit">Delete account permanently</button><a class="button-link" href="/settings">Cancel</a></div></form></section>"#,
        html_escape::encode_double_quoted_attribute(csrf),
        html_escape::encode_double_quoted_attribute(delete_intent)
    )
}

/// Standalone password form used for the forced-password-reset flow and
/// direct visits to `/settings/password`.
pub(super) async fn password_change_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SettingsQuery>,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let notice = if query.required.as_deref() == Some("1") {
        Some((
            "error",
            "You must change your password before using the rest of your account.",
        ))
    } else {
        SettingsSave::from_query(query.saved.as_deref()).map(|save| ("success", save.details().2))
    };
    Ok(Html(password_change_page_html(
        &state, &user, &csrf, notice,
    )))
}

pub(super) fn password_change_page_html(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
    notice: Option<(&str, &str)>,
) -> String {
    let notice_html =
        notice.map_or_else(String::new, |(kind, message)| render::notice(kind, message));
    let hint = password_hint(state);
    let new_password_attrs = render::password_length_attrs(
        state.settings.accounts.min_password_length,
        "new-password-requirement",
    );
    let confirm_new_password_attrs = render::password_length_attrs(
        state.settings.accounts.min_password_length,
        "confirm-new-password-requirement",
    );
    let logout = small_form("/logout", csrf, "Log out", "Log out of this session");
    let restricted = if user.must_change_password {
        r#"<p class="settings-section-help">An administrator requires this account to set a new password before it can be used again.</p>"#
    } else {
        ""
    };
    format!(
        r#"{notice_html}<section class="panel settings-card settings-security-panel" data-testid="settings-card"><h2>Change password</h2><p class="settings-section-help">Update the password used to sign in to this account.</p>{restricted}{}<div class="actions">{logout}</div></section>"#,
        password_form_html(
            csrf,
            &hint,
            &new_password_attrs,
            &confirm_new_password_attrs
        ),
    )
}

pub(super) fn password_hint(state: &AppState) -> String {
    if state.settings.accounts.min_password_length == 0 {
        "No minimum password length is currently required.".to_owned()
    } else {
        format!(
            "Password must be at least {} characters.",
            state.settings.accounts.min_password_length
        )
    }
}

pub(super) fn password_form_html(
    csrf: &str,
    hint: &str,
    new_password_attrs: &str,
    confirm_new_password_attrs: &str,
) -> String {
    format!(
        r#"<form method="post" action="/settings/password" class="settings-password-form"><input type="hidden" name="csrf" value="{}"><label for="current_password">Current password</label><div class="password-control"><input id="current_password" name="current_password" type="password" autocomplete="current-password"><button type="button" class="password-toggle" data-password-toggle="current_password" aria-label="Show current password">Show</button></div><label for="new_password">New password</label><p class="field-help" id="new-password-requirement">{}</p><div class="password-control"><input id="new_password" name="new_password" type="password" autocomplete="new-password"{}><button type="button" class="password-toggle" data-password-toggle="new_password" aria-label="Show new password">Show</button></div><label for="confirm_new_password">Confirm new password</label><p class="field-help" id="confirm-new-password-requirement">{}</p><div class="password-control"><input id="confirm_new_password" name="confirm_new_password" type="password" autocomplete="new-password"{}><button type="button" class="password-toggle" data-password-toggle="confirm_new_password" aria-label="Show new password confirmation">Show</button></div><div class="settings-form-actions"><button type="submit">Change password</button></div></form>"#,
        html_escape::encode_double_quoted_attribute(csrf),
        html_escape::encode_text(hint),
        new_password_attrs,
        html_escape::encode_text(hint),
        confirm_new_password_attrs,
    )
}

pub(super) async fn change_username(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<UsernameChangeForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let password_ok = auth::verify_user_password(&state.pool, user.id, &form.password).await?;
    if !password_ok {
        return settings_response(
            &state,
            &user,
            &headers,
            StatusCode::UNAUTHORIZED,
            "error",
            "Password is incorrect.",
        )
        .await;
    }
    match identity::change_username(&state.pool, &state.settings, user.id, &form.new_username).await
    {
        Ok(_change) => Ok(SettingsSave::Username.redirect()),
        Err(err) => {
            settings_response(
                &state,
                &user,
                &headers,
                StatusCode::BAD_REQUEST,
                "error",
                &err.to_string(),
            )
            .await
        }
    }
}

pub(super) async fn cancel_deletion(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    account::cancel_deletion(&state.pool, user.id).await?;
    Ok(SettingsSave::DeleteCancelled.redirect())
}
