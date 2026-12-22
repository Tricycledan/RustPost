//! Profile editor markup for the account settings page.

pub struct SettingsProfile {
    pub display_name: String,
    pub bio: String,
    pub location: String,
    pub website: String,
    pub nsfw_blur_enabled: bool,
    pub liked_posts_public: bool,
    pub follow_approval_required: bool,
    pub picture_path: Option<String>,
    pub banner_path: Option<String>,
}

pub fn profile_editor(
    profile: &SettingsProfile,
    csrf: &str,
    profile_confirmation: &str,
    accounts: &crate::config::AccountSettings,
) -> String {
    let profile_media = settings_profile_media(
        profile.picture_path.as_deref(),
        profile.banner_path.as_deref(),
        accounts.allow_profile_pictures,
        accounts.allow_profile_banners,
    );
    let profile_fields = format!(
        r#"<div class="settings-fields settings-profile-fields"><label for="display_name">Display name</label><input id="display_name" name="display_name" maxlength="{}" value="{}"><label for="bio">Bio</label><textarea id="bio" name="bio" maxlength="{}">{}</textarea><label for="location">Location</label><input id="location" name="location" value="{}"><label for="website">Website</label><input id="website" type="url" name="website" value="{}"></div>"#,
        accounts.max_display_name_len,
        html_escape::encode_double_quoted_attribute(profile.display_name.as_str()),
        accounts.max_bio_len,
        html_escape::encode_text(profile.bio.as_str()),
        html_escape::encode_double_quoted_attribute(profile.location.as_str()),
        html_escape::encode_double_quoted_attribute(profile.website.as_str()),
    );
    let preference_switches = [
        settings_switch(
            "nsfw_blur_enabled",
            profile.nsfw_blur_enabled,
            "Blur NSFW media",
            "Hide NSFW media previews behind a reveal control.",
        ),
        settings_switch(
            "liked_posts_public",
            profile.liked_posts_public,
            "Make liked posts public",
            "Allow other people to view your Likes tab on your profile.",
        ),
        settings_switch(
            "follow_approval_required",
            profile.follow_approval_required,
            "Require approval for new followers",
            "New followers must be approved before they can follow you. Existing followers are kept, and pending requests are not affected.",
        ),
    ]
    .join("");
    let jump_links = r##"<nav class="settings-category-nav" aria-label="Settings sections"><a href="#profile-settings-form">Profile and privacy</a><a href="#muted-words">Muted words</a><a href="#blocked-users">Blocked and muted users</a><a href="#password">Password and username</a><a href="#recovery-phrase">Recovery phrase</a><a href="#account-data">Account data</a></nav>"##;
    format!(
        r#"<section class="panel settings-card settings-profile-editor" data-testid="settings-card"><div class="settings-editor-bar"><div><h1>Account settings</h1><p class="muted">Profile, privacy, media, and account controls.</p></div></div>{jump_links}<form id="profile-settings-form" method="post" enctype="multipart/form-data" class="settings-profile-form"><input type="hidden" name="csrf" value="{}"><div class="settings-section settings-section-media"><div class="settings-section-heading"><h2>Profile media</h2><p class="settings-section-help">Avatar and banner images for your profile header.</p></div>{}</div><div class="settings-section settings-section-profile"><div class="settings-section-heading"><h2>Profile</h2><p class="settings-section-help">Your name, bio, location, and link as shown on your profile.</p></div>{}</div><div class="settings-section settings-section-preferences"><div class="settings-section-heading"><h2>Preferences and privacy</h2><p class="settings-section-help">Control NSFW media blur and profile activity visibility.</p></div><div class="settings-switch-list">{}</div></div><div id="profile-save">{profile_confirmation}<div class="settings-form-actions"><button class="primary" type="submit">Save profile settings</button></div></div></form></section>"#,
        html_escape::encode_double_quoted_attribute(csrf),
        profile_media,
        profile_fields,
        preference_switches,
    )
}

fn settings_profile_media(
    picture_path: Option<&str>,
    banner_path: Option<&str>,
    allow_profile_pictures: bool,
    allow_profile_banners: bool,
) -> String {
    let banner = banner_path.map_or_else(
        || {
            r#"<div class="settings-banner-preview placeholder" aria-hidden="true"></div>"#
                .to_owned()
        },
        |path| {
            format!(
                r#"<img class="settings-banner-preview" src="{}" alt="">"#,
                html_escape::encode_double_quoted_attribute(path)
            )
        },
    );
    let picture = picture_path.map_or_else(
        || {
            r#"<div class="settings-picture-preview placeholder" aria-hidden="true"></div>"#
                .to_owned()
        },
        |path| {
            format!(
                r#"<img class="settings-picture-preview" src="{}" alt="">"#,
                html_escape::encode_double_quoted_attribute(path)
            )
        },
    );
    let banner_controls = if allow_profile_banners {
        settings_media_actions(
            "settings-banner-actions",
            "banner",
            "banner",
            "Change banner",
            banner_path.map(|_| ("delete_banner", "delete_banner", "Remove banner")),
        )
    } else {
        settings_media_disabled("Profile banners are disabled.")
    };
    let picture_controls = if allow_profile_pictures {
        settings_media_actions(
            "settings-picture-actions",
            "profile_picture",
            "profile_picture",
            "Change profile picture",
            picture_path.map(|_| {
                (
                    "delete_profile_picture",
                    "delete_profile_picture",
                    "Remove profile picture",
                )
            }),
        )
    } else {
        settings_media_disabled("Profile pictures are disabled.")
    };
    format!(
        r#"<div class="settings-profile-media"><div class="settings-banner-wrap settings-media-frame" data-profile-media-frame>{banner}{banner_controls}</div><div class="settings-picture-row"><div class="settings-picture-wrap settings-media-frame" data-profile-media-frame>{picture}{picture_controls}</div></div></div>"#
    )
}

fn settings_media_actions(
    action_class: &str,
    file_id: &str,
    file_name: &str,
    change_label: &str,
    delete: Option<(&str, &str, &str)>,
) -> String {
    let delete_control =
        delete.map_or_else(String::new, |(delete_id, delete_name, delete_label)| {
            settings_media_delete_control(delete_id, delete_name, delete_label)
        });
    format!(
        r#"<div class="settings-media-actions {action_class}">{}{delete_control}</div><span class="sr-only" aria-live="polite" data-profile-media-status></span>"#,
        settings_media_file_control(file_id, file_name, change_label),
        action_class = html_escape::encode_double_quoted_attribute(action_class),
    )
}

fn settings_media_file_control(input_id: &str, name: &str, label: &str) -> String {
    let input_id = html_escape::encode_double_quoted_attribute(input_id);
    let name = html_escape::encode_double_quoted_attribute(name);
    let label_attr = html_escape::encode_double_quoted_attribute(label);
    let label_text = html_escape::encode_text(label);
    format!(
        r#"<span class="settings-media-control"><input class="settings-media-input" id="{input_id}" name="{name}" type="file" accept="image/*" aria-label="{label_attr}" data-profile-media-file><label class="settings-media-icon-button settings-media-change" for="{input_id}" title="{label_attr}">{}<span class="sr-only">{label_text}</span></label></span>"#,
        super::icon_svg("edit"),
    )
}

fn settings_media_delete_control(input_id: &str, name: &str, label: &str) -> String {
    let input_id = html_escape::encode_double_quoted_attribute(input_id);
    let name = html_escape::encode_double_quoted_attribute(name);
    let label_attr = html_escape::encode_double_quoted_attribute(label);
    let label_text = html_escape::encode_text(label);
    format!(
        r#"<span class="settings-media-control"><input class="settings-media-delete-input" id="{input_id}" name="{name}" type="checkbox" value="true" aria-label="{label_attr}" data-profile-media-delete><label class="settings-media-icon-button settings-media-remove" for="{input_id}" title="{label_attr}">{}<span class="sr-only">{label_text}</span></label></span>"#,
        super::icon_svg("trash"),
    )
}

fn settings_media_disabled(message: &str) -> String {
    format!(
        r#"<p class="settings-media-disabled">{}</p>"#,
        html_escape::encode_text(message),
    )
}

fn settings_switch(id: &str, checked: bool, label: &str, help: &str) -> String {
    let checked_attr = if checked { " checked" } else { "" };
    let help_id = format!("{id}-help");
    format!(
        r#"<label class="settings-switch-row" for="{id}"><span class="settings-switch-copy"><span class="settings-switch-label">{label}</span><span class="settings-switch-help" id="{help_id}">{help}</span></span><span class="settings-switch-toggle"><input class="settings-switch-input" id="{id}" name="{id}" type="checkbox" role="switch" value="true"{checked_attr} aria-describedby="{help_id}"><span class="settings-switch-control" aria-hidden="true"></span></span></label>"#,
        id = html_escape::encode_double_quoted_attribute(id),
        help_id = html_escape::encode_double_quoted_attribute(&help_id),
        label = html_escape::encode_text(label),
        help = html_escape::encode_text(help),
    )
}
