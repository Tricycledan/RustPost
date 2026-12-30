use crate::config::Settings;

/// Reserved for the first administrator; see [`normalize_admin_username`].
pub(crate) const FIRST_ADMIN_USERNAME: &str = "admin";

const RESERVED_USERNAMES: &[&str] = &[
    "api",
    "assets",
    "auth",
    "login",
    "logout",
    "onboarding",
    "register",
    "search",
    "settings",
    "static",
    "uploads",
];

/// # Errors
/// Returns an error for an empty, oversized, reserved, or malformed username.
pub fn normalize_username(username: &str, max_len: usize) -> anyhow::Result<String> {
    let normalized = normalize_admin_username(username, max_len)?;
    if normalized == FIRST_ADMIN_USERNAME {
        anyhow::bail!("username is reserved");
    }
    Ok(normalized)
}

/// Applies the shared username rules but accepts `admin`.
///
/// This does not grant the name. Account creation must still confirm, in the
/// transaction that inserts the account, that no administrator exists.
///
/// # Errors
/// Returns an error for an empty, oversized, malformed, or otherwise reserved username.
pub fn normalize_admin_username(username: &str, max_len: usize) -> anyhow::Result<String> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        anyhow::bail!("username cannot be empty");
    }
    if trimmed.chars().count() > max_len {
        anyhow::bail!("username is too long");
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        anyhow::bail!("username may only contain letters, numbers, underscore, and hyphen");
    }
    let normalized = trimmed.to_ascii_lowercase();
    if RESERVED_USERNAMES.contains(&normalized.as_str()) {
        anyhow::bail!("username is reserved");
    }
    Ok(normalized)
}

/// # Errors
/// Returns an error if the password is too short or contains control characters.
pub fn validate_password(password: &str, settings: &Settings) -> anyhow::Result<()> {
    if password.chars().count() < settings.accounts.min_password_length {
        anyhow::bail!("password is too short");
    }
    if password.chars().any(char::is_control) {
        anyhow::bail!("password contains control characters");
    }
    Ok(())
}

/// # Errors
/// Returns an error if the text is too long, contains unsupported control characters, or is empty without media.
pub fn clean_post_text(text: &str, max_chars: usize, media_count: usize) -> anyhow::Result<String> {
    let trimmed = text.trim();
    if trimmed.chars().count() > max_chars {
        anyhow::bail!(crate::rejection::Rejection::Invalid("post is too long"));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        anyhow::bail!(crate::rejection::Rejection::Invalid(
            "post contains unsupported control characters"
        ));
    }
    if trimmed.is_empty() && media_count == 0 {
        anyhow::bail!(crate::rejection::Rejection::Invalid(
            "post text or media is required"
        ));
    }
    Ok(trimmed.to_owned())
}

/// # Errors
/// Returns an error if the display name or bio exceeds the configured limit or contains unsupported control characters.
pub fn validate_profile_text(
    display_name: &str,
    bio: &str,
    settings: &Settings,
) -> anyhow::Result<()> {
    if display_name.chars().count() > settings.accounts.max_display_name_len {
        anyhow::bail!(
            "Display name must be {} characters or fewer.",
            settings.accounts.max_display_name_len
        );
    }
    if bio.chars().count() > settings.accounts.max_bio_len {
        anyhow::bail!(
            "Bio must be {} characters or fewer.",
            settings.accounts.max_bio_len
        );
    }
    if display_name.chars().any(char::is_control)
        || bio.chars().any(|ch| ch.is_control() && ch != '\n')
    {
        anyhow::bail!("profile contains unsupported control characters");
    }
    Ok(())
}

pub(crate) fn is_safe_profile_website_url(website: &str) -> bool {
    website.parse::<axum::http::Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("http" | "https")) && uri.authority().is_some()
    })
}
