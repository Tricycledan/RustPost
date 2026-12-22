//! Profiles for the server subsystem.

use super::{post_actions::user_profile_path, *};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/users/{username}", get(profile))
        .route("/users/{username}/followers", get(profile_followers))
        .route("/users/{username}/following", get(profile_following))
        .route("/users/{id}/follow", post(follow))
        .route("/users/{id}/follow/approve", post(approve_follow_request))
        .route("/users/{id}/follow/reject", post(reject_follow_request))
        .route("/users/{id}/follow/cancel", post(cancel_follow_request))
        .route("/users/{id}/unfollow", post(unfollow))
        .route("/follow-requests", get(follow_requests))
        .route("/users/{id}/block", get(block_confirm).post(block))
        .route("/users/{id}/unblock", post(unblock))
}

/// Renders the page for a handle no account currently owns.
///
/// When the handle appears in `username_history`, the page lists the accounts
/// that previously held it instead of silently resolving to a different
/// person. Unknown handles keep the normal 404 response.
pub(super) async fn historical_username_page(
    state: &AppState,
    user: Option<&CurrentUser>,
    headers: &HeaderMap,
    requested: &str,
) -> AppResult<Html<String>> {
    let normalized = requested.trim().to_ascii_lowercase();
    let holders = identity::historical_username_holders(&state.pool, &normalized).await?;
    if holders.is_empty() {
        if instance::username_was_released(&state.pool, &normalized).await? {
            let csrf = form_csrf(state, headers).await?;
            let body = render::released_username_page(&normalized);
            return Ok(Html(
                page_layout(state, user, csrf.as_deref(), "Released username", &body).await?,
            ));
        }
        return Err(AppError::NotFound);
    }
    let csrf = form_csrf(state, headers).await?;
    let body = render::historical_username_page(&normalized, &holders);
    Ok(Html(
        page_layout(state, user, csrf.as_deref(), "Username history", &body).await?,
    ))
}

pub(super) fn profile_tab_from_query(tab: Option<&str>) -> social::ProfileTimelineTab {
    match tab {
        Some("replies") => social::ProfileTimelineTab::Replies,
        Some("media") => social::ProfileTimelineTab::Media,
        Some("likes") => social::ProfileTimelineTab::Likes,
        _ => social::ProfileTimelineTab::Posts,
    }
}

struct ProfileLookup {
    id: i64,
    username: String,
    display_name: String,
    bio: String,
    location: String,
    website: String,
    picture_path: Option<String>,
    banner_path: Option<String>,
    liked_posts_public: bool,
    is_suspended: bool,
}

async fn lookup_profile(pool: &SqlitePool, username: &str) -> AppResult<Option<ProfileLookup>> {
    let normalized = username.to_ascii_lowercase();
    Ok(pool
        .call(move |conn| {
            conn.query_row(
                r"
        SELECT u.id, u.username, u.display_name, u.bio, u.location, u.website,
          pic.public_path AS profile_picture_path,
          banner.public_path AS banner_path,
          u.liked_posts_public,
          u.is_suspended
        FROM users u
        LEFT JOIN media pic ON pic.id = u.profile_picture_media_id
        LEFT JOIN media banner ON banner.id = u.banner_media_id
        WHERE u.normalized_username = ? AND u.is_deleted = 0
        ",
                [normalized],
                |row| {
                    Ok(ProfileLookup {
                        id: row.get(0)?,
                        username: row.get(1)?,
                        display_name: row.get(2)?,
                        bio: row.get(3)?,
                        location: row.get(4)?,
                        website: row.get(5)?,
                        picture_path: row.get(6)?,
                        banner_path: row.get(7)?,
                        liked_posts_public: row.get::<_, i64>(8)? != 0,
                        is_suspended: row.get::<_, i64>(9)? != 0,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
        .await?)
}

pub(super) async fn profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(query): Query<ProfileQuery>,
) -> AppResult<Html<String>> {
    let user = current(&state, &headers).await?;
    let active_tab = profile_tab_from_query(query.tab.as_deref());
    let Some(profile) = lookup_profile(&state.pool, &username).await? else {
        return historical_username_page(&state, user.as_ref(), &headers, &username).await;
    };
    let profile_id = profile.id;
    let csrf = form_csrf(&state, &headers).await?;
    let viewer_id = user.as_ref().map(|u| u.id);
    let owner_or_admin =
        viewer_id == Some(profile_id) || user.as_ref().is_some_and(|viewer| viewer.is_admin);
    let relationship = social::profile_relationship(&state.pool, viewer_id, profile_id).await?;
    let activity_visible = (!profile.is_suspended || owner_or_admin)
        && social::profile_activity_visible(&state.pool, viewer_id, profile_id).await?;
    let private_likes = active_tab == social::ProfileTimelineTab::Likes
        && !(profile.liked_posts_public || viewer_id == Some(profile_id));
    let pinned = if active_tab == social::ProfileTimelineTab::Posts && activity_visible {
        social::profile_pinned_post(&state.pool, viewer_id, profile_id).await?
    } else {
        None
    };
    let (posts, navigation) = profile_history(
        &state.pool,
        &profile,
        viewer_id,
        active_tab,
        &query,
        activity_visible && !private_likes,
        pinned.as_ref(),
    )
    .await?;
    let (followers, following) = social::follow_counts(&state.pool, profile_id).await?;
    let username_history = identity::username_history(&state.pool, profile_id).await?;
    let username_was_released =
        instance::username_was_released(&state.pool, &profile.username.to_ascii_lowercase())
            .await?;
    let activity_note = if activity_visible {
        private_likes.then_some(("This user’s likes are private", ""))
    } else {
        profile_state_note(profile.is_suspended, owner_or_admin, relationship)
    };
    let body = render::profile_page(
        &render::ProfileHeader {
            id: profile_id,
            username: &profile.username,
            display_name: &profile.display_name,
            bio: &profile.bio,
            location: &profile.location,
            website: &profile.website,
            picture_path: profile.picture_path.as_deref(),
            banner_path: profile.banner_path.as_deref(),
            controls: profile_controls(viewer_id, csrf.as_deref(), profile_id, relationship),
            followers,
            following,
            username_history: &username_history,
            username_was_released,
        },
        &render::ProfileActivity {
            active_tab,
            posts: &posts,
            pinned: pinned.as_ref(),
            navigation: &navigation,
            activity_note,
            viewer: user.as_ref(),
            csrf: csrf.as_deref(),
            post_controls: post_controls(&state, user.as_ref()),
        },
    );
    Ok(Html(
        page_layout(
            &state,
            user.as_ref(),
            csrf.as_deref(),
            &profile.username,
            &body,
        )
        .await?,
    ))
}

async fn profile_history(
    pool: &SqlitePool,
    profile: &ProfileLookup,
    viewer_id: Option<i64>,
    active_tab: social::ProfileTimelineTab,
    query: &ProfileQuery,
    timeline_visible: bool,
    pinned: Option<&social::PostView>,
) -> AppResult<(Vec<social::PostView>, String)> {
    let history = if timeline_visible {
        social::history::page(
            pool,
            viewer_id,
            social::history::Surface::Profile {
                i: profile.id,
                tab: active_tab,
            },
            query.older.as_deref(),
            query.newer.as_deref(),
        )
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?
    } else {
        social::history::Page {
            posts: Vec::new(),
            older: None,
            newer: None,
        }
    };
    let tab_name = match active_tab {
        social::ProfileTimelineTab::Posts => "posts",
        social::ProfileTimelineTab::Replies => "replies",
        social::ProfileTimelineTab::Media => "media",
        social::ProfileTimelineTab::Likes => "likes",
    };
    let navigation = timelines::history_navigation(
        &format!("/users/{}?tab={tab_name}", profile.username),
        &history,
    );
    let mut posts = history.posts;
    if let Some(pinned) = pinned {
        posts.retain(|post| {
            !(post.event_kind == social::TimelineEventKind::Post && post.id == pinned.id)
        });
    }
    Ok((posts, navigation))
}

const fn profile_controls(
    viewer_id: Option<i64>,
    csrf: Option<&str>,
    profile_id: i64,
    relationship: social::ProfileRelationship,
) -> render::ProfileControls<'_> {
    let (Some(viewer_id), Some(csrf)) = (viewer_id, csrf) else {
        return render::ProfileControls::Guest;
    };
    if viewer_id == profile_id {
        render::ProfileControls::Own
    } else if relationship.blocks_viewer {
        render::ProfileControls::BlockedByProfile
    } else if relationship.blocked {
        render::ProfileControls::Unblock { csrf }
    } else {
        render::ProfileControls::Social {
            csrf,
            follow: render::FollowButtonState::from_flags(
                relationship.following,
                relationship.requested,
            ),
            muted: relationship.muted,
        }
    }
}

/// A human-readable explanation for why a profile's activity is hidden.
const fn profile_state_note(
    is_suspended: bool,
    owner_or_admin: bool,
    relationship: social::ProfileRelationship,
) -> Option<(&'static str, &'static str)> {
    if owner_or_admin {
        return None;
    }
    if relationship.blocked {
        return Some((
            "You blocked this account",
            "Unblock this account to see their posts and interact again.",
        ));
    }
    if relationship.blocks_viewer {
        return Some((
            "Activity unavailable",
            "This account's posts and replies are not visible to you.",
        ));
    }
    if relationship.muted {
        return Some((
            "You muted this account",
            "Their posts stay hidden from your feeds until you unmute them.",
        ));
    }
    if is_suspended {
        return Some((
            "Account suspended",
            "This account's posts and replies are not visible.",
        ));
    }
    None
}

pub(super) async fn profile_identity(
    pool: &SqlitePool,
    username: &str,
) -> anyhow::Result<Option<(i64, String, String)>> {
    let normalized_username = username.to_ascii_lowercase();
    pool.call(move |conn| {
        conn.query_row(
            r"
            SELECT id, username, display_name
            FROM users
            WHERE normalized_username = ? AND is_deleted = 0
            ",
            [normalized_username],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(Into::into)
    })
    .await
}

pub(super) async fn profile_followers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(query): Query<AccountListQuery>,
) -> AppResult<Html<String>> {
    let user = current(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers).await?;
    let Some((profile_id, profile_username, display_name)) =
        profile_identity(&state.pool, &username).await?
    else {
        return Err(AppError::NotFound);
    };
    let (accounts, has_more) = social::followers_accounts(
        &state.pool,
        profile_id,
        user.as_ref().map(|user| user.id),
        query.after,
    )
    .await?;
    let body = format!(
        "{}{}{}",
        render::page_header(
            &format!("{display_name} followers"),
            &format!("Users who follow @{profile_username}.")
        ),
        render::account_links_with_empty_state(
            &accounts,
            render::EmptyState::new("No followers yet.", "Followers will appear here.",),
        ),
        account_list_next_link(
            &format!("/users/{profile_username}/followers"),
            &accounts,
            has_more
        )
    );
    Ok(Html(
        page_layout(
            &state,
            user.as_ref(),
            csrf.as_deref(),
            &format!("{display_name} followers"),
            &body,
        )
        .await?,
    ))
}

pub(super) async fn profile_following(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(query): Query<AccountListQuery>,
) -> AppResult<Html<String>> {
    let user = current(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers).await?;
    let Some((profile_id, profile_username, display_name)) =
        profile_identity(&state.pool, &username).await?
    else {
        return Err(AppError::NotFound);
    };
    let (accounts, has_more) = social::following_accounts_for_profile(
        &state.pool,
        profile_id,
        user.as_ref().map(|user| user.id),
        query.after,
    )
    .await?;
    let body = format!(
        "{}{}{}",
        render::page_header(
            &format!("{display_name} following"),
            &format!("Users @{profile_username} follows.")
        ),
        render::account_links_with_empty_state(
            &accounts,
            render::EmptyState::new(
                "Not following anyone yet.",
                "Followed accounts will appear here.",
            ),
        ),
        account_list_next_link(
            &format!("/users/{profile_username}/following"),
            &accounts,
            has_more
        )
    );
    Ok(Html(
        page_layout(
            &state,
            user.as_ref(),
            csrf.as_deref(),
            &format!("{display_name} following"),
            &body,
        )
        .await?,
    ))
}

/// Renders the "Show more" link for keyset-paginated account lists.
pub(super) fn account_list_next_link(
    base: &str,
    accounts: &[social::AccountView],
    has_more: bool,
) -> String {
    if !has_more {
        return String::new();
    }
    let Some(last) = accounts.last() else {
        return String::new();
    };
    let cursor = last.username.to_ascii_lowercase();
    let cursor = html_escape::encode_double_quoted_attribute(&cursor);
    let base = html_escape::encode_double_quoted_attribute(base);
    format!(
        r#"<p class="account-list-more"><a class="button-link" href="{base}?after={cursor}">Show more accounts</a></p>"#
    )
}

pub(super) async fn block_confirm(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    let path = user_profile_path(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let username = path.strip_prefix("/users/").ok_or(AppError::NotFound)?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let form = render::block_confirmation_form(id, username, &csrf, false);
    let body = format!(r#"<section class="panel">{form}</section>"#);
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Block account", &body).await?,
    ))
}

pub(super) async fn follow(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::follow(&state.pool, user.id, id)
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?;
    if enhanced_request(&headers) {
        return Ok(Json(follow_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(Redirect::to(&account_action_return(&state.pool, &headers, id).await?).into_response())
}

pub(super) async fn approve_follow_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::approve_follow_request(&state.pool, user.id, id)
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?;
    Ok(Redirect::to("/follow-requests").into_response())
}

pub(super) async fn reject_follow_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::reject_follow_request(&state.pool, user.id, id)
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?;
    Ok(Redirect::to("/follow-requests").into_response())
}

pub(super) async fn cancel_follow_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::cancel_follow_request(&state.pool, user.id, id)
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?;
    if enhanced_request(&headers) {
        return Ok(Json(follow_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(Redirect::to("/follow-requests").into_response())
}

pub(super) async fn follow_requests(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let incoming = social::incoming_follow_requests(&state.pool, user.id).await?;
    let outgoing = social::outgoing_follow_requests(&state.pool, user.id).await?;
    let body = render::follow_requests_page(&incoming, &outgoing, &csrf);
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Follow requests", &body).await?,
    ))
}

pub(super) async fn unfollow(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::unfollow(&state.pool, user.id, id).await?;
    if enhanced_request(&headers) {
        return Ok(Json(follow_action_response(&state.pool, user.id, id).await?).into_response());
    }
    Ok(Redirect::to(&account_action_return(&state.pool, &headers, id).await?).into_response())
}

pub(super) async fn block(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::block(&state.pool, user.id, id)
        .await
        .map_err(|err| {
            tracing::warn!(blocker_id = user.id, blocked_id = id, error = %err, "block rejected");
            AppError::BadRequest(err.to_string())
        })?;
    let mut target = account_action_return(&state.pool, &headers, id).await?;
    if target.split('?').next() == Some(&format!("/users/{id}/block")) {
        target = user_profile_path(&state.pool, id)
            .await?
            .unwrap_or_else(|| "/home".to_owned());
    }
    Ok(Redirect::to(&target).into_response())
}

pub(super) async fn unblock(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    social::unblock(&state.pool, user.id, id).await?;
    Ok(super::settings::SettingsSave::Unblocked.redirect())
}
