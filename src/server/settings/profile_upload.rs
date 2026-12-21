//! Bounded profile settings form parsing and upload cleanup.

use axum::extract::{Multipart, multipart::Field};
use axum::http::HeaderMap;

use crate::errors::{AppError, AppResult};
use crate::media;

use super::ParsedProfileUpdate;
use crate::server::{AppState, multipart::read_form_text, validate_csrf};

pub(super) async fn parse_profile_update(
    state: &AppState,
    headers: &HeaderMap,
    user_id: i64,
    multipart: Multipart,
) -> AppResult<ParsedProfileUpdate> {
    let mut form = ParsedProfileUpdate {
        pending_uploads: media::PendingUploads::new(&state.pool, &state.paths),
        csrf_token: String::new(),
        display_name: String::new(),
        bio: String::new(),
        location: String::new(),
        website: String::new(),
        delete_profile_picture: false,
        delete_banner: false,
        nsfw_blur_enabled: false,
        liked_posts_public: false,
        follow_approval_required: false,
        profile_picture_media_id: None,
        banner_media_id: None,
    };
    let outcome = fill_profile_update_form(state, headers, user_id, multipart, &mut form).await;
    if outcome.is_err() {
        cleanup_profile_uploads(state, &form).await;
    }
    outcome.map(|()| form)
}

async fn fill_profile_update_form(
    state: &AppState,
    headers: &HeaderMap,
    user_id: i64,
    mut multipart: Multipart,
    form: &mut ParsedProfileUpdate,
) -> AppResult<()> {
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
            "display_name" => form.display_name = read_form_text(field).await?,
            "bio" => form.bio = read_form_text(field).await?,
            "location" => form.location = read_form_text(field).await?,
            "website" => form.website = read_form_text(field).await?,
            "nsfw_blur_enabled" => form.nsfw_blur_enabled = true,
            "liked_posts_public" => form.liked_posts_public = true,
            "follow_approval_required" => form.follow_approval_required = true,
            "delete_profile_picture" => form.delete_profile_picture = true,
            "delete_banner" => form.delete_banner = true,
            "profile_picture" if field.file_name().is_some() => {
                validate_csrf(&state.pool, headers, &form.csrf_token).await?;
                fill_profile_picture_upload(state, user_id, form, field).await?;
            }
            "banner" if field.file_name().is_some() => {
                validate_csrf(&state.pool, headers, &form.csrf_token).await?;
                fill_banner_upload(state, user_id, form, field).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn fill_profile_picture_upload(
    state: &AppState,
    user_id: i64,
    form: &mut ParsedProfileUpdate,
    field: Field<'_>,
) -> AppResult<()> {
    if form.profile_picture_media_id.is_some() {
        return Err(AppError::BadRequest(
            "choose only one profile picture".to_owned(),
        ));
    }
    if !state.settings.accounts.allow_profile_pictures {
        return Err(AppError::Forbidden);
    }
    if field.file_name().is_none_or(|name| name.trim().is_empty()) {
        return Ok(());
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
        .map_err(|err| {
            tracing::warn!(target: "rustpost::server::portability_routes", error = %err, "profile picture upload rejected");
            AppError::BadRequest(err.to_string())
        })?,
    );
    if let Some(id) = form.profile_picture_media_id {
        form.pending_uploads.track(id);
    }
    Ok(())
}

async fn fill_banner_upload(
    state: &AppState,
    user_id: i64,
    form: &mut ParsedProfileUpdate,
    field: Field<'_>,
) -> AppResult<()> {
    if form.banner_media_id.is_some() {
        return Err(AppError::BadRequest("choose only one banner".to_owned()));
    }
    if !state.settings.accounts.allow_profile_banners {
        return Err(AppError::Forbidden);
    }
    if field.file_name().is_none_or(|name| name.trim().is_empty()) {
        return Ok(());
    }
    form.banner_media_id = Some(
        media::save_banner_upload(
            &state.pool,
            &state.settings,
            &state.paths,
            &state.ffmpeg,
            user_id,
            field,
        )
        .await
        .map_err(|err| {
            tracing::warn!(target: "rustpost::server::portability_routes", error = %err, "profile banner upload rejected");
            AppError::BadRequest(err.to_string())
        })?,
    );
    if let Some(id) = form.banner_media_id {
        form.pending_uploads.track(id);
    }
    Ok(())
}

/// Deletes profile media that was uploaded for a settings save that did not
/// complete, so rejected saves do not leave orphaned uploads behind.
pub(super) async fn cleanup_profile_uploads(state: &AppState, form: &ParsedProfileUpdate) {
    for media_id in [form.profile_picture_media_id, form.banner_media_id]
        .into_iter()
        .flatten()
    {
        if let Err(error) = media::delete_media(&state.pool, &state.paths, media_id).await {
            tracing::warn!(
                target: "rustpost::server::portability_routes",
                media_id,
                error = %error,
                "failed to clean up media uploaded for a rejected settings save"
            );
        }
    }
}
