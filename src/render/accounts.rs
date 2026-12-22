//! Accounts for the render subsystem.

use std::fmt::Write as _;

use super::{
    CurrentUser, EmptyState, FollowButtonState, FollowRequestDirection, FollowRequestView,
    PostControls, PostView, ProfileTimelineTab, compact_empty_state, layout,
};

#[must_use]
pub fn thread_back_control() -> String {
    r#"<div class="thread-nav"><a class="thread-back" href="/home" data-history-back aria-label="Back" title="Back"><svg aria-hidden="true" viewBox="0 0 24 24"><path d="M11 5 4 12l7 7 1.8-1.8L8.9 13H20v-2H8.9l3.9-4.2L11 5z"/></svg><span class="sr-only">Back</span></a></div>"#
        .to_owned()
}

/// "Previously known as" note for profiles that changed handles.
#[must_use]
pub fn username_history_note(history: &[crate::identity::UsernameHistoryEntry]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let handles = history
        .iter()
        .map(|entry| format!("@{}", entry.username))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"<p class="username-history" data-testid="username-history">Previously known as {}</p>"#,
        html_escape::encode_text(&handles)
    )
}

/// Renders the page for a handle that no current account owns but that has
/// history on this instance, so old profile links cannot silently resolve to a
/// different person.
#[must_use]
pub fn historical_username_page(
    requested: &str,
    holders: &[crate::identity::HistoricalUsernameHolder],
) -> String {
    let rows = holders
        .iter()
        .fold(String::new(), |mut html, holder| {
            let _ = write!(html,
                r#"<li><a class="author-name" href="/users/{}">{}</a> <span class="username">@{}</span> <span class="muted">held until {}</span></li>"#,
                html_escape::encode_double_quoted_attribute(&holder.username),
                html_escape::encode_text(&holder.display_name),
                html_escape::encode_text(&holder.username),
                html_escape::encode_text(&holder.changed_at),
            );
        html
    });
    format!(
        r#"<section class="panel" data-testid="historical-username"><h1>No account uses @{requested}</h1><p>This handle is not in use right now, but it was used before. RustPost does not redirect old profile links so they cannot silently point at a different person.</p><h2>Accounts that previously used this handle</h2><ul class="username-history-list">{rows}</ul></section>"#,
        requested = html_escape::encode_text(requested),
    )
}

/// Notice rendered on a profile whose handle was previously held by a
/// permanently deleted account, so an old link cannot silently appear to
/// represent the deleted account.
#[must_use]
pub fn released_username_profile_note() -> String {
    r#"<p class="username-history" data-testid="released-username-note">This handle was previously used by an account that has since been permanently deleted. The current profile is a different account.</p>"#
        .to_owned()
}

/// Page rendered for a handle released by a permanently deleted account.
///
/// Used when no current account owns the handle. Old profile URLs remain
/// distinguishable from the deleted account without blocking the handle from
/// being claimed again.
#[must_use]
pub fn released_username_page(requested: &str) -> String {
    format!(
        r#"<section class="panel" data-testid="released-username"><h1>No account uses @{requested}</h1><p>This handle was used by an account that has since been permanently deleted. The name is available again, and this page does not represent the deleted account.</p><p><a class="button-link" href="/register">Register this handle</a></p></section>"#,
        requested = html_escape::encode_text(requested),
    )
}

/// Renders the maintenance page shown for state-changing requests that are
/// disabled while maintenance mode is on.
#[must_use]
pub fn maintenance_page(site_name: &str, notice: &str) -> String {
    let body = format!(
        r#"<section class="panel error-panel"><p class="eyebrow">503 unavailable</p><h1>Maintenance in progress</h1><p>{}</p><p><a class="button-link" href="/home">Back to Home Feed</a></p></section>"#,
        html_escape::encode_text(notice)
    );
    layout(None, "Maintenance in progress", &body, site_name)
}

/// Pending follow requests, split into incoming requests awaiting the viewer's
/// decision and outgoing requests the viewer can cancel.
#[must_use]
pub fn follow_requests_page(
    incoming: &[FollowRequestView],
    outgoing: &[FollowRequestView],
    csrf: &str,
) -> String {
    format!(
        r"{}{}",
        follow_request_section(
            "Follow requests",
            "Accounts that need your approval before they can follow you.",
            incoming,
            csrf,
            FollowRequestDirection::Incoming,
        ),
        follow_request_section(
            "Sent requests",
            "Requests you sent to protected accounts. You can cancel them here.",
            outgoing,
            csrf,
            FollowRequestDirection::Outgoing,
        ),
    )
}

pub(super) fn follow_request_section(
    title: &str,
    help: &str,
    requests: &[FollowRequestView],
    csrf: &str,
    direction: FollowRequestDirection,
) -> String {
    let content = if requests.is_empty() {
        match direction {
            FollowRequestDirection::Incoming => compact_empty_state(
                "No follow requests.",
                "Requests appear here when someone asks to follow a protected account.",
            ),
            FollowRequestDirection::Outgoing => compact_empty_state(
                "No sent requests.",
                "Requests you send to protected accounts appear here.",
            ),
        }
    } else {
        let rows = requests
            .iter()
            .map(|request| follow_request_row(request, csrf, direction))
            .collect::<String>();
        format!(r#"<div class="follow-request-list">{rows}</div>"#)
    };
    format!(
        r#"<section class="panel" data-testid="follow-requests-panel"><h2>{}</h2><p class="muted">{}</p>{content}</section>"#,
        html_escape::encode_text(title),
        html_escape::encode_text(help),
    )
}

pub(super) fn follow_request_row(
    request: &FollowRequestView,
    csrf: &str,
    direction: FollowRequestDirection,
) -> String {
    let csrf = html_escape::encode_double_quoted_attribute(csrf);
    let username = html_escape::encode_double_quoted_attribute(&request.username);
    let actions = match direction {
        FollowRequestDirection::Incoming => {
            let approve = format!(
                r#"<form method="post" action="/users/{}/follow/approve"><input type="hidden" name="csrf" value="{csrf}"><button type="submit">Approve</button></form>"#,
                request.user_id
            );
            let reject = format!(
                r#"<form method="post" action="/users/{}/follow/reject"><input type="hidden" name="csrf" value="{csrf}"><button type="submit">Reject</button></form>"#,
                request.user_id
            );
            format!("{approve}{reject}")
        }
        FollowRequestDirection::Outgoing => format!(
            r#"<form method="post" action="/users/{}/follow/cancel"><input type="hidden" name="csrf" value="{csrf}"><button type="submit">Cancel request</button></form>"#,
            request.user_id
        ),
    };
    let avatar = request.profile_picture_path.as_ref().map_or_else(
        || {
            let initial = request.display_name.chars().next().unwrap_or('R');
            format!(
                r#"<span class="post-avatar placeholder" aria-hidden="true">{}</span>"#,
                html_escape::encode_text(&initial.to_string())
            )
        },
        |path| {
            format!(
                r#"<img class="post-avatar" src="{}" alt="" loading="lazy">"#,
                html_escape::encode_double_quoted_attribute(path)
            )
        },
    );
    format!(
        r#"<article class="follow-request-row" data-testid="follow-request-row">{avatar}<div><a class="author-name" href="/users/{username}">{}</a> <span class="username">@{}</span><p>{}</p><p class="muted">Requested {}</p></div><div class="actions">{actions}</div></article>"#,
        html_escape::encode_text(&request.display_name),
        html_escape::encode_text(&request.username),
        html_escape::encode_text(&request.bio),
        html_escape::encode_text(&request.created_at),
    )
}

pub enum ProfileControls<'a> {
    Guest,
    Own,
    BlockedByProfile,
    Unblock {
        csrf: &'a str,
    },
    Social {
        csrf: &'a str,
        follow: FollowButtonState,
        muted: bool,
    },
}

pub struct ProfileHeader<'a> {
    pub id: i64,
    pub username: &'a str,
    pub display_name: &'a str,
    pub bio: &'a str,
    pub location: &'a str,
    pub website: &'a str,
    pub picture_path: Option<&'a str>,
    pub banner_path: Option<&'a str>,
    pub controls: ProfileControls<'a>,
    pub followers: i64,
    pub following: i64,
    pub username_history: &'a [crate::identity::UsernameHistoryEntry],
    pub username_was_released: bool,
}

pub struct ProfileActivity<'a> {
    pub active_tab: ProfileTimelineTab,
    pub posts: &'a [PostView],
    pub pinned: Option<&'a PostView>,
    pub navigation: &'a str,
    pub activity_note: Option<(&'static str, &'static str)>,
    pub viewer: Option<&'a CurrentUser>,
    pub csrf: Option<&'a str>,
    pub post_controls: PostControls,
}

pub fn profile_page(profile: &ProfileHeader<'_>, activity: &ProfileActivity<'_>) -> String {
    let ProfileHeader {
        id: profile_id,
        username: profile_username,
        display_name,
        bio,
        location,
        website,
        picture_path,
        banner_path,
        followers,
        following,
        ..
    } = *profile;
    let controls = profile_controls(profile);
    let picture = picture_path.map_or_else(
        || r#"<div class="profile-picture" aria-hidden="true"></div>"#.to_owned(),
        |path| {
            format!(
                r#"<img class="profile-picture" src="{}" alt="">"#,
                html_escape::encode_double_quoted_attribute(path)
            )
        },
    );
    let banner = banner_path.map_or_else(
        || r#"<div class="profile-banner" aria-hidden="true"></div>"#.to_owned(),
        |path| {
            format!(
                r#"<img class="profile-banner" src="{}" alt="">"#,
                html_escape::encode_double_quoted_attribute(path)
            )
        },
    );
    let website_link = render_profile_website_link(website);
    let location_line = if location.trim().is_empty() {
        String::new()
    } else {
        format!(
            r#"<p class="profile-meta">{}</p>"#,
            html_escape::encode_text(location)
        )
    };
    let bio_line = if bio.trim().is_empty() {
        String::new()
    } else {
        format!(
            r#"<p class="profile-bio">{}</p>"#,
            html_escape::encode_text(bio)
        )
    };
    let mut username_history = username_history_note(profile.username_history);
    if profile.username_was_released {
        username_history.push_str(&released_username_profile_note());
    }
    let counts = format!(
        r#"<p class="counts"><a href="/users/{}/followers" data-profile-followers="{}">{}</a><a href="/users/{}/following" data-profile-following="{}">{}</a></p>"#,
        html_escape::encode_double_quoted_attribute(profile_username),
        profile_id,
        count_label(followers, "follower", "followers"),
        html_escape::encode_double_quoted_attribute(profile_username),
        profile_id,
        count_label(following, "following", "following"),
    );
    let pinned = activity.pinned.map_or_else(String::new, |post| {
        activity
            .post_controls
            .pinned(post, activity.viewer, activity.csrf)
    });
    let tabs = super::profile_tabs(profile_username, activity.active_tab);
    let timeline = profile_timeline(activity);
    format!(
        r#"<section class="panel profile">{}<div class="profile-heading">{}<div class="profile-main"><div class="profile-title-row"><div><h1>{}</h1><p class="muted">@{}</p></div>{}</div>{}{}{}{}{}</div></div></section>{}{}{}"#,
        banner,
        picture,
        html_escape::encode_text(display_name),
        html_escape::encode_text(profile_username),
        controls,
        counts,
        username_history,
        bio_line,
        location_line,
        website_link,
        pinned,
        tabs,
        timeline
    )
}

fn profile_timeline(activity: &ProfileActivity<'_>) -> String {
    let mut timeline = if let Some((title, message)) = activity.activity_note {
        super::empty_state(title, message)
    } else {
        activity.post_controls.timeline(
            activity.posts,
            activity.viewer,
            activity.csrf,
            profile_tab_empty_state(activity.active_tab),
        )
    };
    timeline.push_str(activity.navigation);
    timeline
}

const fn profile_tab_empty_state(tab: ProfileTimelineTab) -> EmptyState<'static> {
    match tab {
        ProfileTimelineTab::Posts => {
            EmptyState::new("No posts yet.", "This profile has not posted yet.")
        }
        ProfileTimelineTab::Replies => {
            EmptyState::new("No replies yet.", "This profile has not replied yet.")
        }
        ProfileTimelineTab::Media => EmptyState::new(
            "No media posts yet.",
            "Media posts and replies will appear here.",
        ),
        ProfileTimelineTab::Likes => {
            EmptyState::new("No likes yet.", "Liked posts will appear here.")
        }
    }
}

/// Renders "1 follower" / "2 followers" without a separate plural forms crate.
fn count_label(count: i64, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn render_profile_website_link(website: &str) -> String {
    let website = website.trim();
    if website.is_empty() || !crate::validation::is_safe_profile_website_url(website) {
        return String::new();
    }
    format!(
        r#"<p class="profile-meta profile-website"><a href="{}" rel="noopener noreferrer nofollow">{}</a></p>"#,
        html_escape::encode_double_quoted_attribute(website),
        html_escape::encode_text(website)
    )
}

fn profile_controls(profile: &ProfileHeader<'_>) -> String {
    let profile_id = profile.id;
    let (csrf, follow, muted) = match profile.controls {
        ProfileControls::Guest => return String::new(),
        ProfileControls::Own => return r#"<div class="actions profile-actions"><a class="button-link" href="/settings">Settings</a></div>"#.to_owned(),
        ProfileControls::BlockedByProfile => return r#"<div class="actions profile-actions"><span class="profile-state-note">This account blocked you.</span></div>"#.to_owned(),
        ProfileControls::Unblock { csrf } => {
            return format!(
                r#"<div class="actions profile-actions"><span class="profile-state-note">You blocked this account.</span><span class="actions profile-secondary">{}</span></div>"#,
                small_form(
                    &format!("/users/{profile_id}/unblock"),
                    csrf,
                    "Unblock",
                    "Unblock this account"
                )
            );
        }
        ProfileControls::Social { csrf, follow, muted } => (csrf, follow, muted),
    };
    let follow_action = super::follow_form(profile_id, csrf, follow);
    let mute_action = if muted {
        small_form(
            &format!("/users/{profile_id}/unmute"),
            csrf,
            "Unmute",
            "Unmute this account",
        )
    } else {
        small_form(
            &format!("/users/{profile_id}/mute"),
            csrf,
            "Mute",
            "Mute this account",
        )
    };
    let confirmation = block_confirmation_form(profile_id, profile.username, csrf, true);
    format!(
        r#"<div class="actions profile-actions">{follow_action}<span class="actions profile-secondary"><a class="button-link profile-block-trigger" href="/users/{profile_id}/block" data-block-trigger>Block</a>{mute_action}</span><dialog class="panel block-dialog" aria-labelledby="block-title" aria-describedby="block-consequences" data-block-dialog>{confirmation}</dialog></div>"#,
    )
}

pub fn block_confirmation_form(id: i64, username: &str, csrf: &str, dialog: bool) -> String {
    let cancel = if dialog {
        r#"<button type="button" data-block-cancel autofocus>Cancel</button>"#.to_owned()
    } else {
        format!(
            r#"<a class="button-link" href="/users/{}" autofocus>Cancel</a>"#,
            html_escape::encode_double_quoted_attribute(username),
        )
    };
    let (heading, handle, csrf) = (
        if dialog { "h2" } else { "h1" },
        html_escape::encode_text(username),
        html_escape::encode_double_quoted_attribute(csrf),
    );
    format!(
        r#"<{heading} id="block-title">Block @{handle}?</{heading}><p id="block-consequences">Blocking removes existing follows in both directions. Unblocking does not restore them.</p><form class="actions" method="post" action="/users/{id}/block"><input type="hidden" name="csrf" value="{csrf}">{cancel}<button class="danger" type="submit">Block</button></form>"#,
    )
}

pub fn small_form(action: &str, csrf: &str, label: &str, title: &str) -> String {
    format!(
        r#"<form method="post" action="{}"><input type="hidden" name="csrf" value="{}"><button type="submit" aria-label="{}" title="{}">{}</button></form>"#,
        html_escape::encode_double_quoted_attribute(action),
        html_escape::encode_double_quoted_attribute(csrf),
        html_escape::encode_double_quoted_attribute(title),
        html_escape::encode_double_quoted_attribute(title),
        html_escape::encode_text(label)
    )
}
