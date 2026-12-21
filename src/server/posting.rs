//! Posting for the server subsystem.

use super::media_routes::{cleanup_post_uploads, cleanup_unattached, set_new_descriptions};
use super::multipart::{read_error, read_form_text};
use super::poll_routes::poll_spec;
use super::post_actions::disabled_action;
use super::*;
use crate::social::PostAction;
use crate::social::recovery::DeleteOutcome;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/posts", post(create_post))
        .route("/posts/{id}", get(thread))
        .route("/posts/{id}/edit", get(edit_post_form).post(edit_post))
        .route("/posts/{id}/delete", get(delete_confirm).post(delete_post))
        .route("/posts/{id}/like", post(toggle_like))
        .route("/posts/{id}/bookmark", post(toggle_bookmark))
        .route("/posts/{id}/pin", post(toggle_pin_post))
        .route("/posts/{id}/repost", post(repost))
        .route("/posts/{id}/quote", get(quote_form).post(quote_post))
        .route("/posts/{id}/reply", post(reply_redirect))
}

enum Submission {
    Draft(Response),
    Published {
        post_id: i64,
        native_redirect: String,
    },
}

pub(super) async fn create_post(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Extension(security): Extension<csrf::RequestSecurity>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult<Response> {
    let addr = SocketAddr::new(security.client_ip.unwrap_or_else(|| addr.ip()), addr.port());
    let user = current(&state, &headers).await?;
    if let Some(user) = &user
        && user.is_suspended
    {
        return Err(AppError::Forbidden);
    }
    if user.is_none() && !state.settings.accounts.anonymous_mode_enabled {
        return Err(AppError::Forbidden);
    }
    let mut form =
        match parse_post_create(&state, &headers, user.as_ref().map(|u| u.id), multipart).await {
            Ok(form) => form,
            Err(error) if enhanced_request(&headers) => {
                return rejection_json(&error).ok_or(error);
            }
            Err(AppError::BadRequest(message)) => {
                return bad_request_page(&state, user.as_ref(), &message).await;
            }
            Err(err) => return Err(err),
        };
    let outcome = if matches!(form.intent.as_str(), "draft" | "schedule") {
        drafts_routes::save_new(&state, &headers, user.as_ref(), &mut form)
            .await
            .map(Submission::Draft)
    } else if !form.retained_media.is_empty() || !matches!(form.intent.as_str(), "" | "publish") {
        Err(AppError::BadRequest("invalid posting action".to_owned()))
    } else {
        finish_post_create(&state, &headers, addr, user.as_ref(), &mut form).await
    };
    if outcome.is_err() {
        cleanup_post_uploads(&state, &form.media_ids).await;
    } else {
        form.pending_uploads.commit();
    }
    match outcome {
        Ok(Submission::Draft(response)) => Ok(response),
        Ok(Submission::Published {
            post_id,
            native_redirect,
        }) => {
            if enhanced_request(&headers) {
                Ok(enhanced_post_response(&state, &headers, user.as_ref(), post_id).await)
            } else {
                Ok(Redirect::to(&native_redirect).into_response())
            }
        }
        Err(error) if enhanced_request(&headers) => rejection_json(&error).ok_or(error),
        Err(error) => {
            let Some((status, message)) = error.correctable() else {
                return Err(error);
            };
            match rejected_composer(
                &state,
                user.as_ref(),
                &form,
                status,
                error.composer_field(),
                message,
            )
            .await
            {
                Ok(response) => Ok(response),
                // The page needs the database too. Report the first problem.
                Err(_) => Err(error),
            }
        }
    }
}

/// Enhanced forms keep their input and files, so they only need the reason.
fn rejection_json(error: &AppError) -> Option<Response> {
    let (status, message) = error.correctable()?;
    let body = error.composer_field().map_or_else(
        || serde_json::json!({ "message": message }),
        |field| serde_json::json!({ "field": field.name(), "message": message }),
    );
    Some((status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

async fn rejected_composer(
    state: &AppState,
    user: Option<&CurrentUser>,
    form: &ParsedPostCreate,
    status: StatusCode,
    field: Option<ComposerField>,
    message: &str,
) -> AppResult<Response> {
    let target = if let Some(id) = form.parent_post_id {
        social::history::thread_page(&state.pool, user.map(|user| user.id), id, None, None)
            .await?
            .map(|thread| thread.requested)
    } else {
        None
    };
    let csrf = user.map(|_| form.csrf_token.as_str());
    let body = render::composer_with_values(
        csrf,
        form.parent_post_id,
        state.settings.posts.max_text_chars,
        &render::ComposerValues {
            target: target.as_ref(),
            text: &form.text,
            scheduled_at: &form.scheduled_at,
            poll_options: &form.poll_options,
            poll_multiple: form.poll_multiple,
            poll_closes_at: &form.poll_closes_at,
            saved_descriptions: &form.recovered_descriptions(&state.settings),
            post_key: &form.post_key,
            nsfw: form.is_nsfw,
            reselect_media: form.media_submitted,
            error: Some((field, message)),
        },
    );
    Ok((
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Html(page_layout(state, user, csrf, "Check the form", &body).await?),
    )
        .into_response())
}

async fn finish_post_create(
    state: &AppState,
    headers: &HeaderMap,
    addr: SocketAddr,
    user: Option<&CurrentUser>,
    form: &mut ParsedPostCreate,
) -> AppResult<Submission> {
    let viewer_id = user.map(|u| u.id);
    if user.is_some() {
        validate_csrf(&state.pool, headers, &form.csrf_token).await?;
    }
    let request_actor = viewer_id.map_or_else(|| "anonymous".to_owned(), user_actor);
    let request_key = if form.post_key.is_empty() {
        Uuid::new_v4().to_string()
    } else {
        form.post_key.clone()
    };
    if let Some(post_id) = social::post_for_request(&state.pool, &request_actor, &request_key)
        .await
        .map_err(AppError::composer)?
    {
        cleanup_unattached(state, &form.media_ids).await;
        return Ok(Submission::Published {
            post_id,
            native_redirect: format!("/posts/{post_id}"),
        });
    }
    // Checked after the lookup: a repeated file can be refused, for example by
    // the quota its first copy used, although the post is already published.
    if let Some(error) = form.media_rejection.take() {
        return Err(error);
    }
    if let Some(parent) = form.parent_post_id {
        ensure_parent_post_exists(&state.pool, parent).await?;
    }
    if form.is_nsfw {
        media::set_media_nsfw(&state.pool, &form.media_ids, true).await?;
    }
    let rate = match viewer_id {
        None => rate_limit::Limit::new(
            rate_limit::Scope::AnonymousPost,
            ip_actor(addr),
            state.settings.moderation.anonymous_posts_per_ip_per_hour,
        ),
        Some(id) if form.parent_post_id.is_some() => rate_limit::Limit::new(
            rate_limit::Scope::Reply,
            user_actor(id),
            state.settings.moderation.replies_per_minute,
        ),
        Some(id) => rate_limit::Limit::new(
            rate_limit::Scope::Post,
            user_actor(id),
            state.settings.moderation.posts_per_minute,
        ),
    };
    let descriptions = form
        .media_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, form.descriptions.get(&i).cloned().unwrap_or_default()))
        .collect();
    set_new_descriptions(&state.pool, viewer_id, descriptions).await?;
    let poll = poll_spec(form)?;
    if poll.is_some() && viewer_id.is_none() {
        return Err(AppError::Forbidden);
    }
    let post_id = social::create_post_with_options(
        &state.pool,
        &state.settings,
        viewer_id,
        &form.text,
        form.parent_post_id,
        &form.media_ids,
        social::PostOptions {
            poll,
            request: Some((request_actor, request_key)),
            rate: Some(rate),
        },
    )
    .await
    .map_err(AppError::composer)?;
    cleanup_unattached(state, &form.media_ids).await;
    let native_redirect = form.parent_post_id.map_or_else(
        || format!("/home#post-{post_id}"),
        |_| format!("/posts/{post_id}#reply-{post_id}"),
    );
    Ok(Submission::Published {
        post_id,
        native_redirect,
    })
}

pub(super) async fn parse_post_create(
    state: &AppState,
    headers: &HeaderMap,
    user_id: Option<i64>,
    multipart: Multipart,
) -> AppResult<ParsedPostCreate> {
    let mut form = ParsedPostCreate {
        pending_uploads: media::PendingUploads::new(&state.pool, &state.paths),
        csrf_token: String::new(),
        text: String::new(),
        parent_post_id: None,
        media_ids: Vec::new(),
        is_nsfw: false,
        intent: String::new(),
        post_key: String::new(),
        scheduled_at: String::new(),
        poll_options: String::new(),
        poll_multiple: false,
        poll_closes_at: String::new(),
        descriptions: std::collections::BTreeMap::new(),
        files: Vec::new(),
        saved_descriptions: std::collections::BTreeMap::new(),
        retained_media: Vec::new(),
        existing_descriptions: std::collections::BTreeMap::new(),
        revision: None,
        media_submitted: false,
        media_rejection: None,
    };
    let outcome = fill_post_create_form(state, headers, user_id, multipart, &mut form).await;
    if outcome.is_err() {
        cleanup_post_uploads(state, &form.media_ids).await;
    }
    outcome.map(|()| form)
}

pub(super) async fn fill_post_create_form(
    state: &AppState,
    headers: &HeaderMap,
    user_id: Option<i64>,
    mut multipart: Multipart,
    form: &mut ParsedPostCreate,
) -> AppResult<()> {
    let mut csrf_seen = false;
    let actions = state.settings.posts.actions();
    let mut staged = Vec::new();
    let mut keys = std::collections::BTreeMap::new();
    let max_media = state.settings.posts.max_media_per_post;
    let recoverable = recovery_limit(&state.settings);
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            // An oversized or interrupted file already has a clearer reason.
            Err(_) if form.media_rejection.is_some() => break,
            Err(err) => return Err(read_error(&err)),
        };
        let Some(name) = field.name() else {
            continue;
        };
        match name {
            "text" => {
                // Multipart encodes a textarea line break as CRLF. Count it as one.
                form.text = read_form_text(field).await?.replace("\r\n", "\n");
            }
            "csrf" => {
                if csrf_seen {
                    return Err(AppError::Csrf);
                }
                csrf_seen = true;
                form.csrf_token = read_form_text(field).await?;
                if user_id.is_some() {
                    validate_csrf(&state.pool, headers, &form.csrf_token).await?;
                }
            }
            "parent_post_id" => {
                actions
                    .require(PostAction::Reply)
                    .map_err(|err| disabled_action(headers, err))?;
                let value = read_form_text(field).await?;
                let value = value.trim();
                if value.is_empty() {
                    return Err(AppError::BadRequest(
                        "reply target is missing; open the post thread and try again".to_owned(),
                    ));
                }
                form.parent_post_id = Some(value.parse::<i64>().map_err(|_parse_err| {
                    AppError::BadRequest(
                        "reply target is invalid; open the post thread and try again".to_owned(),
                    )
                })?);
            }
            "post_key" => form.post_key = read_form_text(field).await?,
            "intent" => form.intent = read_form_text(field).await?,
            "scheduled_at" => form.scheduled_at = read_form_text(field).await?,
            "poll_options" => form.poll_options = read_form_text(field).await?,
            "poll_multiple" => {
                form.poll_multiple = true;
                let _ignored = read_form_text(field).await?;
            }
            "poll_closes_at" => form.poll_closes_at = read_form_text(field).await?,
            "revision" => {
                form.revision = Some(
                    read_form_text(field)
                        .await?
                        .parse()
                        .map_err(|_| AppError::BadRequest("invalid draft revision".to_owned()))?,
                );
            }
            "retain_media" => {
                if form.retained_media.len() >= state.settings.posts.max_media_per_post {
                    return Err(AppError::BadRequest(
                        "too many retained attachments".to_owned(),
                    ));
                }
                form.retained_media.push(
                    read_form_text(field)
                        .await?
                        .parse()
                        .map_err(|_| AppError::BadRequest("invalid attachment".to_owned()))?,
                );
            }
            "alt_lines" => {
                let limit = if form.media_rejection.is_some() {
                    recoverable
                } else {
                    max_media
                };
                let lines = read_form_text(field).await?;
                for (i, line) in lines.lines().enumerate().take(limit) {
                    // A blank line leaves a saved description in place.
                    if !line.trim().is_empty() {
                        form.descriptions.insert(i, line.to_owned());
                    }
                }
            }
            name if let Some(index) = name.strip_prefix("alt_") => {
                let index = field_index(index)?;
                let text = read_form_text(field).await?;
                // The description of an extra file must not hide why it was
                // rejected. Keep it, because that file may be selected again.
                if form.media_rejection.is_some() && index >= max_media {
                    if index < recoverable {
                        form.descriptions.insert(index, text);
                    }
                    continue;
                }
                if index >= max_media || text.chars().count() > 1000 {
                    return Err(AppError::BadRequest("invalid image description".to_owned()));
                }
                form.descriptions.insert(index, text);
            }
            name if let Some(index) = name.strip_prefix("media_key_") => {
                let index = field_index(index)?;
                let key = read_form_text(field).await?;
                if index < recoverable {
                    keys.insert(index, key);
                }
            }
            name if let Some(index) = name.strip_prefix("saved_alt_") => {
                let index = field_index(index)?;
                let text = read_form_text(field).await?;
                if index < recoverable {
                    form.saved_descriptions.entry(index).or_default().text = text;
                }
            }
            name if let Some(index) = name.strip_prefix("saved_file_") => {
                let index = field_index(index)?;
                let file = serde_json::from_str(&read_form_text(field).await?)
                    .map_err(|_| AppError::BadRequest("invalid saved description".to_owned()))?;
                if index < recoverable {
                    form.saved_descriptions.entry(index).or_default().file = file;
                }
            }
            name if let Some(id) = name.strip_prefix("existing_alt_") => {
                let id: i64 = id.parse().map_err(|_| {
                    AppError::BadRequest("invalid attachment description".to_owned())
                })?;
                let text = read_form_text(field).await?;
                if text.chars().count() > 1000
                    || form.existing_descriptions.len() >= state.settings.posts.max_media_per_post
                {
                    return Err(AppError::BadRequest("invalid image description".to_owned()));
                }
                form.existing_descriptions.insert(id, text);
            }
            "nsfw" => {
                form.is_nsfw = true;
                let _ignored = read_form_text(field).await?;
            }
            "media"
                if field
                    .file_name()
                    .is_some_and(|name| !name.trim().is_empty()) =>
            {
                form.media_submitted = true;
                let mut upload = media::UploadField::new(field);
                let name = upload.file_name().unwrap_or_default().to_owned();
                if form.media_rejection.is_none()
                    && form.media_ids.len() + staged.len() >= max_media
                {
                    form.media_rejection = Some(AppError::BadRequest(
                        "too many media attachments".to_owned(),
                    ));
                }
                if form.media_rejection.is_some() {
                    let sha256 = upload.finish().await;
                    form.remember_file(name, sha256, recoverable);
                    continue;
                }
                if user_id.is_some() {
                    validate_csrf(&state.pool, headers, &form.csrf_token).await?;
                }
                if !actions.allows(PostAction::Reply) {
                    match media::PostUpload::stage(
                        &state.pool,
                        &state.settings,
                        &state.paths,
                        user_id,
                        &mut upload,
                    )
                    .await
                    {
                        Ok(upload) => staged.push(upload),
                        Err(error) => form.reject_media(error)?,
                    }
                    let sha256 = upload.finish().await;
                    form.remember_file(name, sha256, recoverable);
                    continue;
                }
                match media::save_upload(
                    &state.pool,
                    &state.settings,
                    &state.paths,
                    &state.ffmpeg,
                    user_id,
                    &mut upload,
                )
                .await
                {
                    Ok(media_id) => {
                        form.pending_uploads.track(media_id);
                        form.media_ids.push(media_id);
                    }
                    Err(error) => form.reject_media(error)?,
                }
                let sha256 = upload.finish().await;
                form.remember_file(name, sha256, recoverable);
            }
            _ => {}
        }
    }
    for upload in staged {
        if form.media_rejection.is_some() {
            break;
        }
        match upload
            .save(&state.pool, &state.settings, &state.paths, &state.ffmpeg)
            .await
        {
            Ok(id) => {
                form.pending_uploads.track(id);
                form.media_ids.push(id);
            }
            Err(error) => form.reject_media(error)?,
        }
    }
    for (index, key) in keys {
        if let Some(file) = form.files.get_mut(index) {
            file.key = key;
        }
    }
    form.reuse_saved_descriptions();
    Ok(())
}

/// Room for a full selection as well as unused text from an earlier one.
const fn recovery_limit(settings: &Settings) -> usize {
    settings.posts.max_media_per_post.saturating_mul(2)
}

fn same_file(saved: &render::FileIdentity, file: &render::FileIdentity) -> bool {
    saved.sha256.is_some() && saved.sha256 == file.sha256 && saved.name == file.name
}

fn field_index(value: &str) -> AppResult<usize> {
    value
        .parse()
        .map_err(|_| AppError::BadRequest("invalid description index".to_owned()))
}

impl ParsedPostCreate {
    /// Tie saved descriptions back to their files by content. A description
    /// entered for this selection wins, even if the script sent it empty.
    fn reuse_saved_descriptions(&mut self) {
        for (index, file) in self.files.iter().enumerate() {
            if self.descriptions.contains_key(&index) {
                continue;
            }
            let found = self
                .saved_descriptions
                .iter()
                .find(|(_, saved)| same_file(&saved.file, file))
                .map(|(id, _)| *id);
            if let Some(saved) = found.and_then(|id| self.saved_descriptions.remove(&id)) {
                self.descriptions.insert(index, saved.text);
            }
        }
        // What is left was not used. Forget only text this selection replaced.
        self.saved_descriptions.retain(|_, saved| {
            !saved.text.trim().is_empty()
                && !self.files.iter().enumerate().any(|(index, file)| {
                    let described = self
                        .descriptions
                        .get(&index)
                        .is_some_and(|text| !text.trim().is_empty());
                    (!file.key.is_empty() && file.key == saved.file.key)
                        || (described && same_file(&saved.file, file))
                })
        });
    }

    /// Every description to offer again after a rejection, with its file.
    pub(super) fn recovered_descriptions(
        &self,
        settings: &Settings,
    ) -> Vec<render::SavedDescription> {
        self.descriptions
            .iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(index, text)| render::SavedDescription {
                file: self.files.get(*index).cloned().unwrap_or_default(),
                text: text.clone(),
            })
            .chain(self.saved_descriptions.values().cloned())
            .take(recovery_limit(settings))
            .collect()
    }

    fn remember_file(&mut self, name: String, sha256: Option<String>, limit: usize) {
        if self.files.len() < limit {
            self.files.push(render::FileIdentity {
                name,
                sha256,
                key: String::new(),
            });
        }
    }

    /// Remember a correctable problem and let parsing continue. Internal
    /// failures stop the request at once.
    fn reject_media(&mut self, error: anyhow::Error) -> AppResult<()> {
        let error = AppError::composer(error);
        if error.correctable().is_none() {
            return Err(error);
        }
        self.media_rejection = Some(error);
        Ok(())
    }
}

pub(super) async fn bad_request_page(
    state: &AppState,
    user: Option<&CurrentUser>,
    message: &str,
) -> AppResult<Response> {
    let body = format!(
        r#"<section class="panel error-panel"><p class="eyebrow">400 error</p><h1>Check the form</h1><p>{}</p><p><a class="button-link" href="/home">Back to Home Feed</a></p></section>"#,
        html_escape::encode_text(message)
    );
    Ok((
        StatusCode::BAD_REQUEST,
        Html(page_layout(state, user, None, "Check the form", &body).await?),
    )
        .into_response())
}

pub(super) async fn thread(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<ThreadQuery>,
) -> AppResult<Html<String>> {
    let user = current(&state, &headers).await?;
    let history = social::history::thread_page(
        &state.pool,
        user.as_ref().map(|u| u.id),
        id,
        query.before,
        query.after,
    )
    .await
    .map_err(|e| AppError::BadRequest(e.to_string()))?
    .ok_or(AppError::NotFound)?;
    let mut navigation = format!(
        r#"<nav aria-label="Conversation history"><a href="/posts/{}">Conversation start</a> "#,
        history.root
    );
    if let Some(parent) = history.requested.parent_post_id {
        let _ = write!(navigation, r#"<a href="/posts/{parent}">Parent post</a> "#);
    }
    if let Some(before) = history.before {
        let _ = write!(
            navigation,
            r#"<a class="button-link" href="/posts/{id}?before={before}">Earlier replies</a> "#
        );
    }
    if let Some(after) = history.after {
        let _ = write!(
            navigation,
            r#"<a class="button-link" href="/posts/{id}?after={after}">Later replies</a> "#
        );
    }
    navigation.push_str("</nav>");
    let csrf = form_csrf(&state, &headers).await?;
    let composer = if state.settings.posts.actions().allows(PostAction::Reply)
        && (user.is_some() || state.settings.accounts.anonymous_mode_enabled)
        && posting_enabled_for(&state, user.as_ref()).await?
    {
        render::composer_with_values(
            csrf.as_deref(),
            Some(id),
            state.settings.posts.max_text_chars,
            &render::ComposerValues {
                target: Some(&history.requested),
                ..render::ComposerValues::default()
            },
        )
    } else {
        String::new()
    };
    let mut posts = history.posts;
    if !posts.iter().any(|p| p.id == id) {
        posts.insert(0, history.requested);
    }
    let body = format!(
        "{}{navigation}{}{}",
        render::thread_back_control(),
        post_controls(&state, user.as_ref()).thread(&posts, user.as_ref(), csrf.as_deref()),
        composer
    );
    let body = format!("{body}{navigation}");
    Ok(Html(
        page_layout(&state, user.as_ref(), csrf.as_deref(), "Thread", &body).await?,
    ))
}

pub(super) async fn edit_post_form(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<ReturnQuery>,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let preview = edit_preview(
        &state.pool,
        user.id,
        id,
        state.settings.posts.post_edit_window_seconds,
    )
    .await?;
    let fallback = edit_return_fallback(&headers, id, preview.parent_post_id);
    let return_to = query
        .return_to
        .as_deref()
        .and_then(|target| safe_edit_return_target(target, id))
        .unwrap_or(fallback);
    let body = format!(
        "{}{}",
        render::thread_back_control(),
        render::edit_post_form(
            &csrf,
            id,
            &preview.text,
            state.settings.posts.max_text_chars,
            &return_to,
        )
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Edit post", &body).await?,
    ))
}

pub(super) async fn edit_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<EditPostForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    match social::edit_post(&state.pool, &state.settings, user.id, id, &form.text).await {
        Ok(_changed) => {
            let target = form
                .return_to
                .as_deref()
                .and_then(|target| safe_edit_return_target(target, id))
                .unwrap_or_else(|| format!("/posts/{id}"));
            Ok(Redirect::to(&target).into_response())
        }
        Err(social::EditPostError::NotFound) => Err(AppError::NotFound),
        Err(social::EditPostError::Forbidden) => Err(AppError::Forbidden),
        Err(
            err @ (social::EditPostError::WindowExpired | social::EditPostError::Validation(_)),
        ) => bad_request_page(&state, Some(&user), &err.to_string()).await,
        Err(social::EditPostError::Database(message)) => {
            Err(AppError::Anyhow(anyhow::anyhow!(message)))
        }
    }
}

pub(super) async fn delete_confirm(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<DeleteQuery>,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let preview = delete_preview(&state.pool, user.id, user.is_admin, id).await?;
    let fallback = delete_return_fallback(&headers, id, preview.parent_post_id);
    let return_to = query
        .return_to
        .as_deref()
        .and_then(|target| safe_delete_return_target(target, id))
        .unwrap_or(fallback);
    let author = preview
        .display_name
        .as_deref()
        .or(preview.username.as_deref())
        .unwrap_or("Deleted user");
    let body = format!(
        r#"<section class="panel"><h1>Delete post?</h1><p class="muted">This will remove the post from timelines and threads.</p><blockquote>{}</blockquote><p class="muted">By {}</p><div class="actions"><form method="post"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="return_to" value="{}"><button class="danger" type="submit">Confirm delete</button></form><a class="button-link" href="{}">Cancel</a></div></section>"#,
        html_escape::encode_text(&preview.text),
        html_escape::encode_text(author),
        html_escape::encode_double_quoted_attribute(&csrf),
        html_escape::encode_double_quoted_attribute(&return_to),
        html_escape::encode_double_quoted_attribute(&return_to)
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Delete post", &body).await?,
    ))
}

pub(super) async fn delete_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let preview = match delete_preview(&state.pool, user.id, user.is_admin, id).await {
        Ok(preview) => preview,
        Err(AppError::NotFound) => {
            let target = safe_delete_return_target(&form.return_to, id)
                .unwrap_or_else(|| "/home".to_owned());
            return Ok(Redirect::to(&target).into_response());
        }
        Err(err) => return Err(err),
    };
    #[cfg(test)]
    if let Some(barrier) = state.delete_preview_barrier.get() {
        barrier.wait().await;
    }
    media::validate_post_media_deletion(&state.pool, &state.paths, id).await?;
    let outcome = social::recovery::delete_with_outcome(
        &state.pool,
        user.id,
        id,
        user.is_admin,
        state.settings.posts.post_delete_recovery_seconds,
    )
    .await?;
    if outcome == DeleteOutcome::Recoverable {
        return Ok(Redirect::to("/settings/deleted-posts").into_response());
    }
    let fallback = preview.parent_post_id.map_or_else(
        || "/home".to_owned(),
        |parent_id| format!("/posts/{parent_id}#post-{parent_id}"),
    );
    let target = safe_delete_return_target(&form.return_to, id).unwrap_or(fallback);
    Ok(Redirect::to(&target).into_response())
}

pub(super) async fn toggle_like(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let is_reply = post_is_reply(&state.pool, id).await?;
    if user_post_relation_exists(&state.pool, "likes", user.id, id).await? {
        social::unlike(&state.pool, user.id, id).await?;
    } else {
        let actions = state.settings.posts.actions();
        actions
            .require(PostAction::Like)
            .map_err(|err| disabled_action(&headers, err))?;
        actions.like(&state.pool, user.id, id).await?;
    }
    if enhanced_request(&headers) {
        return Ok(Json(post_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(redirect_to_post_anchor(&headers, id, is_reply).into_response())
}

pub(super) async fn toggle_bookmark(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let is_reply = post_is_reply(&state.pool, id).await?;
    if user_post_relation_exists(&state.pool, "bookmarks", user.id, id).await? {
        social::unbookmark(&state.pool, user.id, id).await?;
    } else {
        let actions = state.settings.posts.actions();
        actions
            .require(PostAction::Bookmark)
            .map_err(|err| disabled_action(&headers, err))?;
        actions.bookmark(&state.pool, user.id, id).await?;
    }
    if enhanced_request(&headers) {
        return Ok(Json(post_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(redirect_to_post_anchor(&headers, id, is_reply).into_response())
}

pub(super) async fn toggle_pin_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let is_reply = post_is_reply(&state.pool, id).await?;
    if social::pinned_post_id(&state.pool, user.id).await? == Some(id) {
        social::unpin_post(&state.pool, user.id, id).await?;
    } else {
        social::pin_post(&state.pool, user.id, id)
            .await
            .map_err(|err| match err {
                social::PinPostError::NotFound => AppError::NotFound,
                social::PinPostError::Forbidden => AppError::Forbidden,
                social::PinPostError::Database(message) => {
                    AppError::Anyhow(anyhow::anyhow!(message))
                }
            })?;
    }
    Ok(redirect_to_post_anchor(&headers, id, is_reply).into_response())
}

pub(super) async fn repost(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let is_reply = post_is_reply(&state.pool, id).await?;
    let actions = state.settings.posts.actions();
    let existing = user_post_relation_exists(&state.pool, "reposts", user.id, id).await?;
    // Keep the normal toggle budget. When creation is off, an existing
    // relationship can still be removed even if the budget is exhausted.
    match actions.require(PostAction::Repost) {
        Ok(()) => {
            rate_limit::Limit::new(
                rate_limit::Scope::Repost,
                user_actor(user.id),
                state.settings.moderation.reposts_per_minute,
            )
            .check_and_record(&state.pool)
            .await?;
        }
        Err(err) if !existing => return Err(disabled_action(&headers, err)),
        Err(_) => {}
    }
    if existing {
        social::unrepost(&state.pool, user.id, id)
            .await
            .map_err(|err| {
                tracing::warn!(post_id = id, user_id = user.id, error = %err, "unrepost failed");
                AppError::BadRequest(err.to_string())
            })?;
    } else {
        actions
            .repost(&state.pool, user.id, id)
            .await
            .map_err(|err| {
                tracing::warn!(post_id = id, user_id = user.id, error = %err, "repost rejected");
                AppError::BadRequest(err.to_string())
            })?;
    }
    if enhanced_request(&headers) {
        return Ok(Json(post_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(redirect_to_post_anchor(&headers, id, is_reply).into_response())
}

pub(super) async fn quote_form(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    state
        .settings
        .posts
        .actions()
        .require(PostAction::Quote)
        .map_err(|err| disabled_action(&headers, err))?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let preview = social::quote_target_preview(&state.pool, Some(user.id), id)
        .await
        .map_err(|_err| AppError::NotFound)?;
    if preview.unavailable {
        return Err(AppError::NotFound);
    }
    let body = format!(
        "{}{}",
        render::thread_back_control(),
        render::quote_composer(&csrf, &preview, state.settings.posts.max_text_chars)
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Quote post", &body).await?,
    ))
}

pub(super) async fn quote_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<QuoteForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    state
        .settings
        .posts
        .actions()
        .require(PostAction::Quote)
        .map_err(|err| disabled_action(&headers, err))?;
    rate_limit::Limit::new(
        rate_limit::Scope::Repost,
        user_actor(user.id),
        state.settings.moderation.reposts_per_minute,
    )
    .check_and_record(&state.pool)
    .await?;
    let outcome = social::create_quote_post(&state.pool, &state.settings, user.id, id, &form.text)
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?;
    Ok(Redirect::to(&format!("/home#post-{}", outcome.post_id)).into_response())
}

pub(super) async fn reply_redirect(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> AppResult<Redirect> {
    state
        .settings
        .posts
        .actions()
        .require(PostAction::Reply)
        .map_err(|err| disabled_action(&headers, err))?;
    Ok(Redirect::to(&format!("/posts/{id}")))
}

async fn enhanced_post_response(
    state: &AppState,
    headers: &HeaderMap,
    user: Option<&CurrentUser>,
    post_id: i64,
) -> Response {
    let (parent_post_id, html) = match inline_post_card(state, headers, user, post_id).await {
        Ok(card) => card,
        Err(error) => {
            tracing::warn!(post_id, %error, "post saved but inline card unavailable");
            (None, String::new())
        }
    };
    Json(PostCreateResponse {
        kind: "post-created",
        post_id,
        parent_post_id,
        redirect: format!("/posts/{post_id}"),
        html,
    })
    .into_response()
}

async fn inline_post_card(
    state: &AppState,
    headers: &HeaderMap,
    user: Option<&CurrentUser>,
    post_id: i64,
) -> AppResult<(Option<i64>, String)> {
    let viewer_id = user.map(|u| u.id);
    let posts = social::post_thread(&state.pool, viewer_id, post_id).await?;
    let post = posts
        .iter()
        .find(|post| post.id == post_id)
        .ok_or(AppError::NotFound)?;
    let html =
        post_controls(state, user).inline(post, user, form_csrf(state, headers).await?.as_deref());
    Ok((post.parent_post_id, html))
}
