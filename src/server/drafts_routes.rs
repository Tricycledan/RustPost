//! Owner-only draft editing and recovery.

use super::media_routes::{cleanup_post_uploads, cleanup_unattached};
use super::poll_routes::{poll_close_time, poll_spec};
use super::*;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/drafts", get(index))
        .route("/drafts/{id}", get(edit).post(update))
        .route("/drafts/{id}/cancel", post(cancel))
        .route("/drafts/{id}/delete", post(delete))
        .route("/settings/deleted-posts", get(deleted_posts))
        .route("/posts/{id}/restore", post(restore_post))
}

fn bad(error: impl std::fmt::Display) -> AppError {
    AppError::BadRequest(error.to_string())
}
fn esc(value: &str) -> String {
    html_escape::encode_double_quoted_attribute(value).into_owned()
}

fn schedule_time(form: &ParsedPostCreate) -> AppResult<i64> {
    let invalid = |message: &str| {
        AppError::InvalidComposerField(ComposerField::ScheduledAt, message.to_owned())
    };
    let at = social::drafts::parse_utc(&form.scheduled_at)
        .map_err(|_| invalid("Enter a valid publication time in UTC."))?
        .ok_or_else(|| invalid("Choose a publication time in UTC."))?;
    let now = chrono::Utc::now().timestamp();
    if at <= now {
        return Err(invalid("Scheduled time must be in the future."));
    }
    if at > now + 366 * 86_400 {
        return Err(invalid("Schedule must be within the next year."));
    }
    if let Some(close) = poll_spec(form)?.and_then(|poll| poll.closes_at)
        && close <= at
    {
        return Err(AppError::InvalidComposerField(
            ComposerField::PollClosesAt,
            "Poll must close after publication.".to_owned(),
        ));
    }
    Ok(at)
}

fn input(form: &ParsedPostCreate, id: Option<i64>) -> AppResult<social::drafts::DraftInput> {
    let at = match form.intent.as_str() {
        "draft" => None,
        "publish" => Some(chrono::Utc::now().timestamp()),
        "schedule" => Some(schedule_time(form)?),
        _ => return Err(bad("invalid draft action")),
    };
    let mut media_ids = form.retained_media.clone();
    media_ids.extend_from_slice(&form.media_ids);
    let mut descriptions = form
        .media_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, form.descriptions.get(&i).cloned().unwrap_or_default()))
        .collect::<Vec<_>>();
    descriptions.extend(
        form.existing_descriptions
            .iter()
            .filter(|(id, _)| form.retained_media.contains(id))
            .map(|(id, text)| (*id, text.clone())),
    );
    Ok(social::drafts::DraftInput {
        id,
        revision: form.revision,
        client_key: form.post_key.clone(),
        text: form.text.clone(),
        parent_post_id: form.parent_post_id,
        media_ids,
        descriptions,
        scheduled_at: at,
        poll_options: form.poll_options.clone(),
        poll_multiple: form.poll_multiple,
        poll_closes_at: poll_close_time(form)?,
    })
}

pub(super) async fn save_new(
    state: &AppState,
    headers: &HeaderMap,
    user: Option<&CurrentUser>,
    form: &mut ParsedPostCreate,
) -> AppResult<Response> {
    let user = user.ok_or(AppError::Unauthorized)?;
    validate_csrf(&state.pool, headers, &form.csrf_token).await?;
    if !form.post_key.is_empty()
        && let Some(id) = social::drafts::id_for_key(&state.pool, user.id, &form.post_key)
            .await
            .map_err(AppError::composer)?
    {
        cleanup_unattached(state, &form.media_ids).await;
        return Ok(draft_saved(headers, id));
    }
    // As for posts, a repeated submission is recognized before its files.
    if let Some(error) = form.media_rejection.take() {
        return Err(error);
    }
    if !form.retained_media.is_empty() || !form.existing_descriptions.is_empty() {
        return Err(bad("new drafts cannot retain existing attachments"));
    }
    if form.is_nsfw {
        media::set_media_nsfw(&state.pool, &form.media_ids, true).await?;
    }
    let id = social::drafts::save(&state.pool, &state.settings, user.id, input(form, None)?)
        .await
        .map_err(AppError::composer)?;
    cleanup_unattached(state, &form.media_ids).await;
    Ok(draft_saved(headers, id))
}

fn draft_saved(headers: &HeaderMap, id: i64) -> Response {
    let redirect = format!("/drafts/{id}");
    if enhanced_request(headers) {
        Json(serde_json::json!({ "kind": "draft-saved", "redirect": redirect })).into_response()
    } else {
        Redirect::to(&redirect).into_response()
    }
}

pub(super) async fn index(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers).await?;
    let drafts = social::drafts::list(&state.pool, user.id).await?;
    let mut body = render::page_header(
        "Drafts and scheduled posts",
        "Saved to your account across devices. Times are UTC. Publishing resumes when the server is running; maintenance pauses publication.",
    );
    body.push_str(r#"<p><a class="button-link" href="/home#reply">Write a post</a></p>"#);
    for draft in drafts {
        let due = draft
            .scheduled_at
            .map_or_else(String::new, |t| format!(" · {} UTC", time_value(Some(t))));
        let _ = write!(
            body,
            r#"<article class="panel"><h2><a href="/drafts/{}">Draft {}</a></h2><p>{}{}</p><p>{}</p><p>{}</p></article>"#,
            draft.id,
            draft.id,
            esc(&draft.status),
            esc(&due),
            esc(&draft.text.chars().take(300).collect::<String>()),
            esc(&draft.error)
        );
    }
    Ok(Html(
        page_layout(&state, Some(&user), csrf.as_deref(), "Drafts", &body).await?,
    ))
}

async fn owned(state: &AppState, user_id: i64, id: i64) -> AppResult<social::drafts::Draft> {
    social::drafts::list(&state.pool, user_id)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or(AppError::NotFound)
}

fn time_value(time: Option<i64>) -> String {
    time.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map_or_else(String::new, |d| d.format("%Y-%m-%dT%H:%M").to_string())
}

pub(super) async fn edit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers).await?;
    let owner = user.id;
    let published = state
        .pool
        .call(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT published_post_id FROM drafts WHERE id=? AND user_id=?",
                    params![id, owner],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten())
        })
        .await?;
    if let Some(post) = published {
        return Ok(Redirect::to(&format!("/posts/{post}")).into_response());
    }
    let draft = owned(&state, user.id, id).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    Ok(
        editor_page(&state, &user, &csrf, &draft, &Notice::default())
            .await?
            .into_response(),
    )
}

/// Why an edit is being shown again.
#[derive(Default)]
struct Notice<'a> {
    message: &'a str,
    /// The rejected edit. `None` when the draft is shown as saved.
    unsaved: Option<&'a ParsedPostCreate>,
}

async fn editor_page(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
    draft: &social::drafts::Draft,
    shown: &Notice<'_>,
) -> AppResult<Html<String>> {
    let id = draft.id;
    let policy = state
        .settings
        .posts
        .actions()
        .check_reply(draft.parent_post_id);
    let mut attachments = String::new();
    for item in &draft.media {
        let image_attr = if item.media_kind == "image" {
            " data-retained-image"
        } else {
            ""
        };
        let keep = if shown
            .unsaved
            .is_none_or(|form| form.retained_media.contains(&item.id))
        {
            " checked"
        } else {
            ""
        };
        // Documents have no image to describe.
        let description = if item.media_kind == "markdown" {
            String::new()
        } else {
            format!(
                r#"<label>Image description<textarea name="existing_alt_{}" maxlength="1000">{}</textarea></label>"#,
                item.id,
                esc(&item.alt_text)
            )
        };
        let preview = if item.media_kind == "markdown" {
            render::markdown::actions(&item.public_path)
        } else if item.media_kind == "image" {
            format!(
                r#"<img src="{}" alt="{}" width="200" loading="lazy">"#,
                esc(&item.public_path),
                esc(&item.alt_text)
            )
        } else {
            format!(
                r#"<video src="{}" controls preload="metadata"></video>"#,
                esc(&item.public_path)
            )
        };
        if policy.is_err() {
            attachments.push_str(&preview);
            continue;
        }
        let _ = write!(
            attachments,
            r#"<fieldset{image_attr}><legend>Attachment {}</legend>{preview}<label><input type="checkbox" name="retain_media" value="{}"{keep}> Keep attachment</label>{description}<p>Processing: {}</p></fieldset>"#,
            item.id,
            item.id,
            esc(&item.state)
        );
    }
    let parent = draft.parent_post_id.map_or_else(String::new, |id| {
        format!(r#"<input type="hidden" name="parent_post_id" value="{id}">"#)
    });
    let checked = if draft.poll_multiple { " checked" } else { "" };
    let csrf_attr = esc(csrf);
    let nsfw = if shown.unsaved.is_some_and(|form| form.is_nsfw) {
        " checked"
    } else {
        ""
    };
    let alt_lines = shown
        .unsaved
        .map_or_else(String::new, |form| esc(&form.alt_lines()));
    // The script restores these beside each image once it is selected again.
    let captions = shown
        .unsaved
        .filter(|form| !form.descriptions.is_empty())
        .map_or_else(String::new, |form| {
            let json = serde_json::json!(form.descriptions).to_string();
            format!(r#" data-captions="{}""#, esc(&json))
        });
    let media_help = render::attachment_help("draft-media-help");
    let accept = render::MEDIA_ACCEPT;
    let editor = if let Err(disabled) = policy {
        format!(
            r#"<p class="notice">{disabled} You can still read this draft, cancel its schedule or delete it.</p><pre>{}</pre>{attachments}<pre>{}</pre>"#,
            esc(&draft.text),
            esc(&draft.poll_options)
        )
    } else {
        format!(
            r#"<form method="post" action="/drafts/{id}" enctype="multipart/form-data"><input type="hidden" name="csrf" value="{csrf_attr}"><input type="hidden" name="revision" value="{}">{parent}<label>Post text<textarea id="draft-text" name="text" rows="5" data-character-limit="{}">{}</textarea></label>{attachments}<label>Attach more media<input name="media" type="file" multiple accept="{accept}" aria-describedby="draft-media-help" data-composer-media></label>{media_help}<div data-image-descriptions{captions}></div><label><input type="checkbox" data-alt-reminder> Remind me if an image has no description</label><noscript><label>New attachment descriptions, one per line in selection order<textarea name="alt_lines">
{alt_lines}</textarea></label></noscript><label><input type="checkbox" name="nsfw" value="1"{nsfw}> Mark new media as NSFW</label><label>Publish at (UTC)<input type="datetime-local" name="scheduled_at" value="{}"></label><label>Poll choices (2–6, one per line)<textarea name="poll_options" rows="3" maxlength="606">{}</textarea></label><label><input type="checkbox" name="poll_multiple" value="1"{checked}> Allow multiple choices</label><label>Poll closes at (UTC)<input type="datetime-local" name="poll_closes_at" value="{}"></label><button type="submit" name="intent" value="draft">Save draft</button> <button type="submit" name="intent" value="schedule">Schedule</button> <button type="submit" name="intent" value="publish">Publish now</button></form>"#,
            draft.revision,
            state.settings.posts.max_text_chars,
            esc(&draft.text),
            esc(&time_value(draft.scheduled_at)),
            esc(&draft.poll_options),
            esc(&time_value(draft.poll_closes_at)),
        )
    };
    let mut notice = String::new();
    if !shown.message.is_empty() {
        notice.push_str(&render::notice("error", shown.message));
    }
    if shown.unsaved.is_some_and(|form| form.media_submitted) {
        notice.push_str(&render::notice("error", render::RESELECT_MEDIA));
    }
    let body = format!(
        r#"<section class="panel"><h1>Edit draft</h1>{notice}<p>Status: {}. {}</p><p><a href="/drafts">All drafts</a></p>{editor}<form method="post" action="/drafts/{id}/cancel"><input type="hidden" name="csrf" value="{csrf_attr}"><input type="hidden" name="revision" value="{}"><button>Cancel scheduled publication</button></form><form method="post" action="/drafts/{id}/delete"><input type="hidden" name="csrf" value="{csrf_attr}"><input type="hidden" name="revision" value="{}"><button>Delete draft</button></form></section>"#,
        esc(&draft.status),
        esc(&draft.error),
        draft.revision,
        draft.revision
    );
    Ok(Html(
        page_layout(state, Some(user), Some(csrf), "Edit draft", &body).await?,
    ))
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    multipart: Multipart,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    let previous = owned(&state, user.id, id).await?;
    state
        .settings
        .posts
        .actions()
        .check_reply(previous.parent_post_id)
        .map_err(|err| post_actions::disabled_action(&headers, err))?;
    let mut form = posting::parse_post_create(&state, &headers, Some(user.id), multipart).await?;
    validate_csrf(&state.pool, &headers, &form.csrf_token).await?;
    if let Err(error) = save_edit(&state, user.id, id, &previous, &mut form).await {
        let Some((status, message)) = error.correctable() else {
            return Err(error);
        };
        let shown = Notice {
            message,
            unsaved: Some(&form),
        };
        let draft = submitted_draft(previous, &form);
        let page = editor_page(&state, &user, &form.csrf_token, &draft, &shown).await;
        return rejected_edit(status, page).map_err(|_| error);
    }
    for item in previous.media {
        if !form.retained_media.contains(&item.id) {
            cleanup_post_uploads(&state, &[item.id]).await;
        }
    }
    if form.intent == "publish" {
        let published = social::drafts::publish(&state.pool, &state.settings, id)
            .await
            .map_err(AppError::composer)
            .and_then(|post| post.ok_or_else(|| bad("draft was changed; reload to see its state")));
        let error = match published {
            Ok(post) => return Ok(Redirect::to(&format!("/posts/{post}")).into_response()),
            Err(error) => error,
        };
        let Some((status, message)) = error.correctable() else {
            return Err(error);
        };
        // The edit and its files are committed. Only publication was refused.
        let shown = Notice {
            message: &format!("Your draft was saved but not published: {message}"),
            ..Notice::default()
        };
        let Ok(draft) = owned(&state, user.id, id).await else {
            return Err(error);
        };
        let page = editor_page(&state, &user, &form.csrf_token, &draft, &shown).await;
        return rejected_edit(status, page).map_err(|_| error);
    }
    Ok(Redirect::to(&format!("/drafts/{id}")).into_response())
}

async fn save_edit(
    state: &AppState,
    owner: i64,
    id: i64,
    previous: &social::drafts::Draft,
    form: &mut ParsedPostCreate,
) -> AppResult<()> {
    if let Some(error) = form.media_rejection.take() {
        return Err(error);
    }
    if form
        .retained_media
        .iter()
        .chain(form.existing_descriptions.keys())
        .any(|id| !previous.media.iter().any(|m| m.id == *id))
    {
        return Err(bad("attachment does not belong to this draft"));
    }
    if form.is_nsfw {
        media::set_media_nsfw(&state.pool, &form.media_ids, true).await?;
    }
    let input = input(form, Some(id))?;
    social::drafts::save(&state.pool, &state.settings, owner, input)
        .await
        .map_err(AppError::composer)?;
    // The draft now durably owns these uploads, even if rendering or publication later fails.
    form.pending_uploads.commit();
    Ok(())
}

/// Show the unsaved values again. Keep the submitted revision so correcting a
/// stale form still cannot overwrite a newer edit.
fn submitted_draft(
    mut draft: social::drafts::Draft,
    form: &ParsedPostCreate,
) -> social::drafts::Draft {
    let time = |value: &str| social::drafts::parse_utc(value).ok().flatten();
    draft.revision = form.revision.unwrap_or_default();
    draft.text.clone_from(&form.text);
    draft.scheduled_at = time(&form.scheduled_at);
    draft.poll_options.clone_from(&form.poll_options);
    draft.poll_multiple = form.poll_multiple;
    draft.poll_closes_at = time(&form.poll_closes_at);
    for item in &mut draft.media {
        if let Some(text) = form.existing_descriptions.get(&item.id) {
            item.alt_text.clone_from(text);
        }
    }
    draft
}

fn rejected_edit(status: StatusCode, page: AppResult<Html<String>>) -> AppResult<Response> {
    Ok((status, [(header::CACHE_CONTROL, "no-store")], page?).into_response())
}

#[derive(Deserialize)]
pub(super) struct RevisionForm {
    csrf: String,
    revision: i64,
}

async fn cancel_or_delete(
    state: &AppState,
    headers: &HeaderMap,
    id: i64,
    form: RevisionForm,
    delete: bool,
) -> AppResult<Response> {
    let user = require_user(state, headers).await?;
    validate_csrf(&state.pool, headers, &form.csrf).await?;
    let media = social::drafts::cancel(&state.pool, user.id, id, form.revision, delete)
        .await
        .map_err(AppError::composer)?;
    cleanup_post_uploads(state, &media).await;
    Ok(Redirect::to("/drafts").into_response())
}
pub(super) async fn cancel(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<RevisionForm>,
) -> AppResult<Response> {
    cancel_or_delete(&state, &headers, id, form, false).await
}
pub(super) async fn delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<RevisionForm>,
) -> AppResult<Response> {
    cancel_or_delete(&state, &headers, id, form, true).await
}

pub(super) async fn deleted_posts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let owner = user.id;
    let rows=state.pool.call(move |conn| {
        let mut statement=conn.prepare("SELECT p.id,p.text,r.expires_at FROM recoverable_deletions r JOIN posts p ON p.id=r.post_id WHERE r.user_id=? AND p.user_id=? AND p.is_deleted=1 AND r.expires_at>unixepoch() ORDER BY r.expires_at LIMIT 200")?;
        Ok(statement.query_map(params![owner,owner],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?)))?.collect::<Result<Vec<_>,_>>()?)
    }).await?;
    let mut body = render::page_header(
        "Recently deleted posts",
        "Your own deletions can be undone during the configured recovery window. Administrator removals cannot be undone here. Expired media cleanup resumes when the server runs.",
    );
    if rows.is_empty() {
        body.push_str("<p>No posts are currently recoverable.</p>");
    }
    for (id, text, expires) in rows {
        let _ = write!(
            body,
            r#"<article class="panel"><blockquote>{}</blockquote><p>Undo before {} UTC.</p><form method="post" action="/posts/{id}/restore"><input type="hidden" name="csrf" value="{}"><button>Undo deletion</button></form></article>"#,
            esc(&text),
            esc(&chrono::DateTime::from_timestamp(expires, 0)
                .map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M:%S").to_string())),
            esc(&csrf)
        );
    }
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Recently deleted", &body).await?,
    ))
}

pub(super) async fn restore_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::recovery::restore(&state.pool, user.id, id)
        .await
        .map_err(bad)?;
    Ok(Redirect::to(&format!("/posts/{id}")).into_response())
}
