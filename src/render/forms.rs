//! Forms for the render subsystem.

use std::fmt::Write as _;

use super::{
    AccountView, CLIENT_BOOT_SCRIPT, CLIENT_SCRIPT, CurrentUser, EmptyState, FollowButtonState,
    OnboardingPage, PostControls, PostView, QuotePreview, SearchRenderOptions, empty_state,
    icon_svg, notice, quote_preview_card,
};

pub fn login_form(username: &str, message: Option<&str>) -> String {
    let username = html_escape::encode_double_quoted_attribute(username);
    let notice = message.map_or_else(String::new, |message| notice("error", message));
    // The configured minimum applies to new passwords, not existing credentials.
    format!(
        r#"<section class="panel form-card auth-panel" data-testid="form-card"><h1>Log in</h1>{notice}<form method="post" class="auth-form"><label for="username">Username</label><input id="username" name="username" autocomplete="username" value="{username}" required><label for="password">Password</label><div class="password-control"><input id="password" name="password" type="password" autocomplete="current-password"><button type="button" class="password-toggle" data-password-toggle="password" aria-label="Show password">Show</button></div><button class="auth-submit" type="submit">Log in</button></form><p><a href="/reset-password">Forgot your password?</a></p></section>"#
    )
}

pub fn register_form(
    username: &str,
    message: Option<&str>,
    min_password_length: usize,
    captcha: Option<&crate::registration_captcha::RegistrationCaptchaChallenge>,
) -> String {
    let notice = message.map_or_else(String::new, |message| notice("error", message));
    let hint = password_requirement_hint(min_password_length);
    let password_attrs = password_length_attrs(min_password_length, "password-requirement");
    let confirm_attrs = password_length_attrs(min_password_length, "confirm-password-requirement");
    let captcha_html = captcha.map_or_else(String::new, register_captcha_fields);
    let username = html_escape::encode_double_quoted_attribute(username);
    format!(
        r#"<section class="panel form-card auth-panel" data-testid="form-card"><h1>Create account</h1>{notice}<form method="post" class="auth-form"><label for="username">Username</label><input id="username" name="username" autocomplete="username" value="{username}" required><label for="password">Password</label><p class="field-help" id="password-requirement">{hint}</p><div class="password-control"><input id="password" name="password" type="password" autocomplete="new-password"{password_attrs}><button type="button" class="password-toggle" data-password-toggle="password" aria-label="Show password">Show</button></div><label for="confirm_password">Confirm password</label><p class="field-help" id="confirm-password-requirement">{hint}</p><div class="password-control"><input id="confirm_password" name="confirm_password" type="password" autocomplete="new-password"{confirm_attrs}><button type="button" class="password-toggle" data-password-toggle="confirm_password" aria-label="Show password confirmation">Show</button></div>{captcha_html}<button class="auth-submit" type="submit">Create account</button></form></section>"#
    )
}

pub(super) fn register_captcha_fields(
    captcha: &crate::registration_captcha::RegistrationCaptchaChallenge,
) -> String {
    format!(
        r#"<fieldset class="captcha-challenge"><legend>Registration CAPTCHA</legend><input type="hidden" name="captcha_token" value="{}"><img class="captcha-image" src="{}" alt="CAPTCHA challenge image"><label for="captcha_answer">CAPTCHA answer</label><p class="field-help" id="captcha-help">Enter the characters shown in the image. The challenge expires in {} minutes. If it is hard to read, reload this page for a new challenge.</p><input id="captcha_answer" name="captcha_answer" autocomplete="off" autocapitalize="characters" spellcheck="false" required aria-describedby="captcha-help"></fieldset>"#,
        html_escape::encode_double_quoted_attribute(&captcha.token),
        html_escape::encode_double_quoted_attribute(&captcha.image_data_uri),
        captcha.expires_minutes,
    )
}

#[must_use]
pub fn password_length_attrs(min_password_length: usize, described_by: &str) -> String {
    let described_by = html_escape::encode_double_quoted_attribute(described_by);
    if min_password_length == 0 {
        format!(r#" aria-describedby="{described_by}""#)
    } else {
        format!(r#" minlength="{min_password_length}" required aria-describedby="{described_by}""#)
    }
}

pub(super) fn password_requirement_hint(min_password_length: usize) -> String {
    if min_password_length == 0 {
        "No minimum password length is currently required.".to_owned()
    } else if min_password_length == 1 {
        "Password must be at least 1 character.".to_owned()
    } else {
        format!("Password must be at least {min_password_length} characters.")
    }
}

#[must_use]
pub const fn client_script() -> &'static str {
    CLIENT_SCRIPT
}

#[must_use]
pub const fn client_boot_script() -> &'static str {
    CLIENT_BOOT_SCRIPT
}

#[must_use]
pub fn composer(csrf: Option<&str>, parent: Option<i64>, max_text_chars: usize) -> String {
    composer_with_values(csrf, parent, max_text_chars, &ComposerValues::default())
}

/// Browser hint shared by the post and draft pickers. The server checks the
/// bytes and the configured types. Some systems only match the extension.
pub const MEDIA_ACCEPT: &str = "image/*,video/mp4,video/webm,video/quicktime,.md,text/markdown";
pub const RESELECT_MEDIA: &str = "Select your attachments again before submitting.";

/// Say what readers may receive before anything is posted. Conversion is
/// optional and can fail, so this must not promise that metadata is removed.
pub fn attachment_help(id: &str) -> String {
    format!(
        r#"<p class="field-help" id="{id}">Attach images, videos or Markdown (.md) files. Readers may receive your original file, including hidden details such as location. Remove private details before attaching.</p><details><summary>What happens to original files</summary><p>The post usually shows your original when you publish. If a converted copy is already available, as it may be for a saved draft or a file uploaded before, the post shows that copy instead. Your original stays in use while conversion is waiting, and if conversion is off or fails. After a successful conversion the post shows the converted copy, and this site may delete or keep the original. Conversion is not guaranteed to remove hidden details.</p><p><strong>Download video</strong> saves the version the post is showing. <strong>Download original</strong> on a Markdown file saves exactly what you uploaded.</p></details>"#
    )
}

/// What identifies a selected file when it is submitted again. Browsers do not
/// refill file pickers, and neither a position nor a name proves it is the same.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    pub name: String,
    pub sha256: Option<String>,
}

#[derive(Clone, Default)]
pub struct SavedDescription {
    pub file: FileIdentity,
    pub text: String,
}

/// Show descriptions from a rejected form next to the file each was written
/// for. They are used again only for that file, never by position.
pub fn saved_descriptions(saved: &[SavedDescription]) -> String {
    use html_escape::{encode_double_quoted_attribute as attr, encode_text as text};

    if saved.is_empty() {
        return String::new();
    }
    let mut html = String::from(
        r#"<section data-saved-descriptions aria-label="Saved descriptions"><p class="field-help">Your descriptions are saved below. Each one is used again only if you select exactly the same file. For a different or edited file, copy the text you want into that file's description. Text you enter there replaces the saved one.</p>"#,
    );
    for (index, item) in saved.iter().enumerate() {
        let name = if item.file.name.is_empty() {
            format!("attachment {}", index + 1)
        } else {
            item.file.name.clone()
        };
        let file = serde_json::json!(item.file).to_string();
        let _ = write!(
            html,
            r#"<fieldset data-saved-description data-file-name="{}" data-sha256="{}"><label>Saved description for {}<textarea name="saved_alt_{index}" rows="2">
{}</textarea></label><input type="hidden" name="saved_file_{index}" value="{}"></fieldset>"#,
            attr(&item.file.name),
            attr(item.file.sha256.as_deref().unwrap_or_default()),
            text(&name),
            text(&item.text),
            attr(&file),
        );
    }
    html.push_str("</section>");
    html
}

#[derive(Default)]
pub struct ComposerValues<'a> {
    pub target: Option<&'a PostView>,
    pub text: &'a str,
    pub scheduled_at: &'a str,
    pub poll_options: &'a str,
    pub poll_multiple: bool,
    pub poll_closes_at: &'a str,
    pub saved_descriptions: &'a [SavedDescription],
    /// The key of a rejected submission, so correcting it stays one request.
    pub post_key: &'a str,
    pub nsfw: bool,
    pub reselect_media: bool,
    pub error: Option<(Option<crate::errors::ComposerField>, &'a str)>,
}

fn reply_target(post: &PostView) -> String {
    let author = post.username.as_deref().map_or_else(
        || {
            post.anonymous_label
                .as_deref()
                .unwrap_or("this post")
                .to_owned()
        },
        |name| format!("@{name}"),
    );
    format!(
        r#"<p class="reply-target">Replying to <a href="/posts/{}">{}</a></p>"#,
        post.id,
        html_escape::encode_text(&author),
    )
}

pub fn composer_with_values(
    csrf: Option<&str>,
    parent: Option<i64>,
    max_text_chars: usize,
    values: &ComposerValues<'_>,
) -> String {
    use crate::errors::ComposerField;
    use html_escape::{encode_double_quoted_attribute as attr, encode_text as text};

    let request_key = if crate::social::valid_request_key(values.post_key) {
        values.post_key.to_owned()
    } else {
        uuid::Uuid::new_v4().to_string()
    };
    let parent_input = parent.map_or_else(String::new, |id| {
        format!(r#"<input type="hidden" name="parent_post_id" value="{id}">"#)
    });
    let target = values.target.map_or_else(String::new, reply_target);
    let csrf = attr(csrf.unwrap_or_default());
    let input_id = parent.map_or_else(|| "post-text".to_owned(), |id| format!("reply-text-{id}"));
    let mention_menu_id = format!("{input_id}-mention-menu");
    let media_id = parent.map_or_else(|| "post-media".to_owned(), |id| format!("reply-media-{id}"));
    let nsfw_id = parent.map_or_else(|| "post-nsfw".to_owned(), |id| format!("reply-nsfw-{id}"));
    let (heading, label, placeholder, submit) = if parent.is_some() {
        ("Reply", "Write a reply", "Write a reply...", "Reply")
    } else {
        (
            "New post",
            "What is happening?",
            "What's happening?",
            "Post",
        )
    };
    let (invalid_field, message) = values.error.unwrap_or((None, ""));
    let error_attrs = |name: &str| {
        if invalid_field.is_some_and(|field| field.name() == name) {
            format!(r#" aria-invalid="true" aria-describedby="{name}-error""#)
        } else {
            String::new()
        }
    };
    let field_error = |name: &str| {
        let invalid = invalid_field.is_some_and(|field| field.name() == name);
        let (hidden, message) = if invalid {
            ("", message)
        } else {
            (" hidden", "")
        };
        format!(
            r#"<p class="composer-field-error" id="{name}-error" data-field-error="{name}" role="alert"{hidden}>{}</p>"#,
            text(message),
        )
    };
    let form_error = if invalid_field.is_none() && !message.is_empty() {
        notice("error", message)
    } else {
        String::new()
    };
    let reselect = if values.reselect_media {
        notice("error", RESELECT_MEDIA)
    } else {
        String::new()
    };
    // After a rejected submission, reopen the sections that hold values or errors.
    let has_schedule =
        invalid_field == Some(ComposerField::ScheduledAt) || !values.scheduled_at.is_empty();
    let has_poll = matches!(
        invalid_field,
        Some(ComposerField::PollOptions | ComposerField::PollClosesAt)
    ) || !values.poll_options.is_empty()
        || values.poll_multiple
        || !values.poll_closes_at.is_empty();
    let open = |shown: bool| if shown { " open" } else { "" };
    let nsfw_checked = if values.nsfw { " checked" } else { "" };
    let multiple_checked = if values.poll_multiple { " checked" } else { "" };

    format!(
        r#"<section class="composer" id="reply" aria-labelledby="composer-title"><div class="section-heading"><h1 id="composer-title">{heading}</h1><span class="muted character-counter character-counter-normal" data-character-counter="{input_id}" aria-live="polite">{remaining} remaining</span></div>{target}<form method="post" action="/posts" enctype="multipart/form-data" data-enhance="post-create">
<input type="hidden" name="csrf" value="{csrf}">{parent_input}<input type="hidden" name="post_key" value="{request_key}">
{form_error}{reselect}
<label class="sr-only" for="{input_id}">{label}</label>
<div class="composer-surface">
<textarea id="{input_id}" name="text" rows="4" data-character-limit="{max_text_chars}" data-mention-autocomplete aria-autocomplete="list" aria-haspopup="listbox" aria-expanded="false" aria-controls="{mention_menu_id}" placeholder="{placeholder}">
{post_text}</textarea>
<div id="{mention_menu_id}" class="mention-menu" role="listbox" data-mention-menu hidden></div>
<div class="composer-footer"><label class="composer-file-control" for="{media_id}"><input class="composer-file-input" id="{media_id}" name="media" type="file" multiple accept="{MEDIA_ACCEPT}" aria-label="Attach media" aria-describedby="{media_id}-help" data-composer-media><span class="composer-file-button" aria-hidden="true">{attachment_icon}<span>Attach media</span></span></label></div>
<div class="composer-media-selection" data-composer-media-selection><span class="composer-media-summary" data-composer-media-summary></span><label class="check-row composer-nsfw" for="{nsfw_id}"><input id="{nsfw_id}" name="nsfw" type="checkbox" value="true" data-composer-nsfw{nsfw_checked}> Mark media as NSFW</label><button class="composer-clear-media" type="button" data-composer-clear-media hidden>Clear</button></div>
</div>
{text_error}
<details class="composer-attachment-help" data-composer-attachment-help{help_open}><summary>Attachment privacy<noscript> and descriptions</noscript></summary>{media_help}<noscript><label>Attachment descriptions, one per line in selection order (leave a blank line for videos and Markdown files)<textarea name="alt_lines" rows="3"></textarea></label></noscript></details>
{saved}<div data-image-descriptions></div>
<p class="notice success composer-success" data-post-success role="status" hidden></p>
<div class="composer-actions"><button class="primary" type="submit" name="intent" value="publish">{submit}</button><details class="composer-more"{more_open}><summary aria-label="More posting options">More</summary>
<p><button type="submit" name="intent" value="draft">Save draft</button> <a href="/drafts">Your saved drafts and scheduled posts</a> (account required)</p>
<details{schedule_open}><summary>Schedule</summary><label>Publish at (UTC)<input type="datetime-local" name="scheduled_at" value="{scheduled_at}"{schedule_attrs}></label>{schedule_error}
<button type="submit" name="intent" value="schedule">Schedule</button></details>
<details{poll_open}><summary>Add a poll</summary><label>Poll choices (2–6, one per line)<textarea name="poll_options" rows="3" maxlength="606"{poll_attrs}>
{poll_options}</textarea></label>{poll_error}
<label class="check-row"><input type="checkbox" name="poll_multiple" value="1"{multiple_checked}> Allow multiple choices</label>
<label>Poll closes at (UTC, optional)<input type="datetime-local" name="poll_closes_at" value="{poll_closes_at}"{close_attrs}></label>{close_error}</details></details></div>
</form></section>"#,
        remaining = max_text_chars.saturating_sub(values.text.chars().count()),
        post_text = text(values.text),
        media_help = attachment_help(&format!("{media_id}-help")),
        text_error = field_error("text"),
        saved = saved_descriptions(values.saved_descriptions),
        attachment_icon = icon_svg("paperclip"),
        help_open = open(values.reselect_media),
        more_open = open(has_schedule || has_poll),
        schedule_open = open(has_schedule),
        poll_open = open(has_poll),
        scheduled_at = attr(values.scheduled_at),
        poll_options = text(values.poll_options),
        poll_closes_at = attr(values.poll_closes_at),
        schedule_attrs = error_attrs("scheduled_at"),
        schedule_error = field_error("scheduled_at"),
        poll_attrs = error_attrs("poll_options"),
        poll_error = field_error("poll_options"),
        close_attrs = error_attrs("poll_closes_at"),
        close_error = field_error("poll_closes_at"),
    )
}

#[must_use]
pub fn quote_composer(csrf: &str, quote: &QuotePreview, max_text_chars: usize) -> String {
    let preview = quote_preview_card(quote);
    format!(
        r#"<section class="composer quote-composer" aria-labelledby="composer-title"><div class="section-heading"><h1 id="composer-title">Quote post</h1><span class="muted character-counter character-counter-normal" data-character-counter="quote-text" aria-live="polite">{max_text_chars} remaining</span></div>{preview}<form method="post" action="/posts/{}/quote" class="quote-form">
<input type="hidden" name="csrf" value="{}">
<label class="sr-only" for="quote-text">Add your comment</label>
<textarea id="quote-text" name="text" rows="4" data-character-limit="{}" placeholder="Add your thoughts..." required></textarea>
<div class="composer-tools"><span></span><button class="primary" type="submit">Post quote</button></div>
</form></section>"#,
        quote.id,
        html_escape::encode_double_quoted_attribute(csrf),
        max_text_chars
    )
}

#[must_use]
pub fn accounts(accounts: &[AccountView], csrf: &str) -> String {
    if accounts.is_empty() {
        return empty_state(
            "Follow people to build your feed.",
            "Accounts you follow will appear here.",
        );
    }
    let rows = accounts
        .iter()
        .fold(String::new(), |mut html, account| {
            let avatar = account.profile_picture_path.as_ref().map_or_else(
                || {
                    let initial = account.display_name.chars().next().unwrap_or('R');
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
            let action = follow_form(
                account.id,
                csrf,
                if account.viewer_following {
                    FollowButtonState::Following
                } else {
                    FollowButtonState::Follow
                },
            );
            let _ = write!(html,
                r#"<article class="account-row">{}<div><a class="author-name" href="/users/{}">{}</a> <span class="username">@{}</span><p>{}</p></div><div>{}</div></article>"#,
                avatar,
                html_escape::encode_double_quoted_attribute(&account.username),
                html_escape::encode_text(&account.display_name),
                html_escape::encode_text(&account.username),
                html_escape::encode_text(&account.bio),
                action
            );
        html
    });
    format!(r#"<section class="account-list">{rows}</section>"#)
}

#[must_use]
pub fn onboarding_page(page: OnboardingPage<'_>) -> String {
    let picture = page.picture_path.map_or_else(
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
    let picture_control = if page.allow_profile_pictures {
        r#"<label class="file-control" for="profile_picture">Choose profile picture<input id="profile_picture" name="profile_picture" type="file" accept="image/*"></label>"#
            .to_owned()
    } else {
        r#"<p class="muted">Profile pictures are disabled.</p>"#.to_owned()
    };
    let suggestions = if page.suggestions.is_empty() {
        r#"<p class="muted">No local accounts to suggest yet.</p>"#.to_owned()
    } else {
        page.suggestions
            .iter()
            .fold(String::new(), |mut html, account| {
                let avatar = account.profile_picture_path.as_ref().map_or_else(
                    || {
                        let initial = account.display_name.chars().next().unwrap_or('R');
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
                let checked = if account.viewer_following {
                    " checked"
                } else {
                    ""
                };
                let bio = if account.bio.trim().is_empty() {
                    String::new()
                } else {
                    format!(
                        r#"<span class="muted">{}</span>"#,
                        html_escape::encode_text(&account.bio)
                    )
                };
                let _ = write!(html,
                    r#"<label class="onboarding-suggestion">{avatar}<input type="checkbox" name="follow_user_id" value="{}"{checked}><span><strong>{}</strong> <span class="username">@{}</span>{bio}</span></label>"#,
                    account.id,
                    html_escape::encode_text(&account.display_name),
                    html_escape::encode_text(&account.username),
                );
        html
    })
    };
    format!(
        r#"<section class="panel onboarding-panel"><p class="eyebrow">First run</p><h1>Set up your account</h1><form method="post" action="/onboarding" enctype="multipart/form-data" class="onboarding-form"><input type="hidden" name="csrf" value="{}"><div class="onboarding-media-row">{picture}<div>{picture_control}</div></div><div class="settings-fields"><label for="display_name">Display name</label><input id="display_name" name="display_name" maxlength="{}" value="{}"><label for="bio">Bio</label><textarea id="bio" name="bio" maxlength="{}">{}</textarea></div><fieldset class="onboarding-suggestions"><legend>Follow accounts</legend>{suggestions}</fieldset><div class="actions"><button class="primary" type="submit" name="intent" value="save">Finish setup</button><button type="submit" name="intent" value="skip">Skip for now</button></div></form><section class="onboarding-recovery"><h2>Recovery phrase (optional)</h2><p>This site has no email password reset. A 12-word recovery phrase lets you choose a new password if you forget yours. You can set one up now or later in Settings.</p><p class="actions"><a class="button-link" href="/settings/recovery-phrase">Set up a recovery phrase</a></p></section></section>"#,
        html_escape::encode_double_quoted_attribute(page.csrf),
        page.max_display_name_len,
        html_escape::encode_double_quoted_attribute(page.display_name),
        page.max_bio_len,
        html_escape::encode_text(page.bio),
    )
}

#[must_use]
pub fn account_links(accounts: &[AccountView], empty_message: &str) -> String {
    account_links_with_empty_state(accounts, EmptyState::new(empty_message, ""))
}

#[must_use]
pub fn account_links_with_empty_state(accounts: &[AccountView], empty: EmptyState<'_>) -> String {
    if accounts.is_empty() {
        return empty_state(empty.title, empty.message);
    }
    let rows = accounts
        .iter()
        .fold(String::new(), |mut html, account| {
            let avatar = account.profile_picture_path.as_ref().map_or_else(
                || {
                    let initial = account.display_name.chars().next().unwrap_or('R');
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
            let _ = write!(html,
                r#"<article class="account-row" data-testid="account-row">{}<div><a class="author-name" href="/users/{}">{}</a> <span class="username">@{}</span></div></article>"#,
                avatar,
                html_escape::encode_double_quoted_attribute(&account.username),
                html_escape::encode_text(&account.display_name),
                html_escape::encode_text(&account.username)
            );
        html
    });
    format!(r#"<section class="account-list" data-testid="account-list">{rows}</section>"#)
}

#[must_use]
pub fn edit_post_form(
    csrf: &str,
    post_id: i64,
    text: &str,
    max_text_chars: usize,
    return_to: &str,
) -> String {
    format!(
        r#"<section class="composer edit-composer" aria-labelledby="edit-post-title"><div class="section-heading"><h1 id="edit-post-title">Edit post</h1><span class="muted character-counter character-counter-normal" data-character-counter="edit-post-text" aria-live="polite">{max_text_chars} remaining</span></div><form method="post" action="/posts/{post_id}/edit" class="edit-post-form"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="return_to" value="{}"><label class="sr-only" for="edit-post-text">Post text</label><textarea id="edit-post-text" name="text" rows="5" data-character-limit="{max_text_chars}">{}</textarea><div class="composer-tools"><a class="button-link" href="{}">Cancel</a><button class="primary" type="submit">Save edit</button></div></form></section>"#,
        html_escape::encode_double_quoted_attribute(csrf),
        html_escape::encode_double_quoted_attribute(return_to),
        html_escape::encode_text(text),
        html_escape::encode_double_quoted_attribute(return_to),
    )
}

#[must_use]
pub fn search_page(
    site_name: &str,
    query: &str,
    users: &[AccountView],
    posts: &[PostView],
    user: Option<&CurrentUser>,
    csrf: Option<&str>,
    options: SearchRenderOptions,
) -> String {
    PostControls::defaults(options.blur_nsfw_media, options.post_edit_window_seconds)
        .search_page(site_name, query, users, posts, user, csrf)
}

impl PostControls {
    pub fn search_page(
        self,
        site_name: &str,
        query: &str,
        users: &[AccountView],
        posts: &[PostView],
        user: Option<&CurrentUser>,
        csrf: Option<&str>,
    ) -> String {
        let form = search_form(site_name, query);
        let state = if query.is_empty() {
            empty_state(
                "Find posts and people",
                "Search for posts, usernames, mentions, or hashtags.",
            )
        } else if users.is_empty() && posts.is_empty() {
            empty_state("No matching posts or users found.", "Try another search.")
        } else {
            search_results(query, users, posts, user, csrf, self)
        };
        format!("{form}{state}")
    }
}

pub(super) fn search_form(site_name: &str, query: &str) -> String {
    format!(
        r#"<section class="panel search-panel"><h1>Search</h1><form method="get" action="/search" class="search-form"><label class="sr-only" for="q">Search {}</label><input id="q" name="q" type="search" value="{}" placeholder="Search posts, @users, or #tags" autocomplete="off"><button class="primary" type="submit">Search</button></form><p class="field-help">Filters: <code>from:username</code>, <code>after:2026-01-01</code>, <code>before:2026-02-01</code> (UTC), <code>has:media</code>, <code>has:image</code>, <code>has:video</code>, <code>is:bookmarked</code>. Combine filters with words. After is inclusive; before is exclusive.</p></section>"#,
        html_escape::encode_text(site_name),
        html_escape::encode_double_quoted_attribute(query)
    )
}

pub(super) fn search_results(
    query: &str,
    users: &[AccountView],
    posts: &[PostView],
    user: Option<&CurrentUser>,
    csrf: Option<&str>,
    controls: PostControls,
) -> String {
    let total = users.len() + posts.len();
    let plural = if total == 1 { "result" } else { "results" };
    let users_section = search_user_results(users);
    let posts_heading = if users.is_empty() || posts.is_empty() {
        String::new()
    } else {
        r#"<h3 class="section-title">Posts</h3>"#.to_owned()
    };
    let posts_section = if posts.is_empty() {
        String::new()
    } else {
        format!(
            "{posts_heading}{}",
            controls.timeline(posts, user, csrf, EmptyState::default_posts())
        )
    };
    format!(
        r#"<section class="search-results" aria-labelledby="search-results-title"><h2 class="section-title" id="search-results-title">{} {} for "{}"</h2>{}{}</section>"#,
        total,
        plural,
        html_escape::encode_text(query),
        users_section,
        posts_section
    )
}

pub(super) fn search_user_results(users: &[AccountView]) -> String {
    if users.is_empty() {
        return String::new();
    }
    let rows = users
        .iter()
        .fold(String::new(), |mut html, account| {
            let avatar = account.profile_picture_path.as_ref().map_or_else(
                || {
                    let initial = account.display_name.chars().next().unwrap_or('R');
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
            let bio = if account.bio.trim().is_empty() {
                String::new()
            } else {
                format!("<p>{}</p>", html_escape::encode_text(&account.bio))
            };
            let _ = write!(html,
                r#"<article class="account-row search-account">{}<div><a class="author-name" href="/users/{}">{}</a> <span class="username">@{}</span>{}</div></article>"#,
                avatar,
                html_escape::encode_double_quoted_attribute(&account.username),
                html_escape::encode_text(&account.display_name),
                html_escape::encode_text(&account.username),
                bio
            );
        html
    });
    format!(
        r#"<section class="panel search-users" aria-labelledby="search-users-title"><h3 class="section-title" id="search-users-title">People</h3><div class="account-list">{rows}</div></section>"#
    )
}

#[must_use]
pub fn follow_form(user_id: i64, csrf: &str, state: FollowButtonState) -> String {
    let (action, label, aria_label, active) = match state {
        FollowButtonState::Following => (
            format!("/users/{user_id}/unfollow"),
            "Following",
            "Unfollow this account",
            true,
        ),
        FollowButtonState::Requested => (
            format!("/users/{user_id}/follow/cancel"),
            "Requested",
            "Cancel follow request",
            false,
        ),
        FollowButtonState::Follow => (
            format!("/users/{user_id}/follow"),
            "Follow",
            "Follow this account",
            false,
        ),
    };
    format!(
        r#"<form method="post" action="{}" data-enhance="follow" data-follow-user="{}"><input type="hidden" name="csrf" value="{}"><button class="follow-button{}" type="submit" aria-pressed="{}" aria-label="{}" title="{}">{}</button></form>"#,
        html_escape::encode_double_quoted_attribute(&action),
        user_id,
        html_escape::encode_double_quoted_attribute(csrf),
        if active { " active" } else { "" },
        if active { "true" } else { "false" },
        html_escape::encode_double_quoted_attribute(aria_label),
        html_escape::encode_double_quoted_attribute(aria_label),
        html_escape::encode_text(label)
    )
}
