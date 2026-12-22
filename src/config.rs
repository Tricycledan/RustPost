pub mod admin_fields;
mod paths;

pub use paths::RuntimePaths;

use std::fs;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::media::MediaKind;

pub const DEFAULT_POST_EDIT_WINDOW_SECONDS: u64 = 15;
pub const MAX_POST_EDIT_WINDOW_SECONDS: u64 = 300;
pub const DEFAULT_DELETION_GRACE_PERIOD_DAYS: u64 = 30;
pub const MAX_DELETION_GRACE_PERIOD_DAYS: u64 = 3_650;

/// Default ceiling for the compressed size of one account archive.
///
/// Applies both to upload (`/settings/import`) and to export output. This is
/// the *compressed* limit; see [`DEFAULT_MAX_ARCHIVE_EXPANDED_BYTES`] for the
/// independent decompressed-content ceiling.
pub const DEFAULT_MAX_ARCHIVE_UPLOAD_BYTES: u64 = 300 * 1024 * 1024;
/// Default ceiling for the total decompressed media bytes extracted from one
/// account archive. Independent of the compressed upload limit so a small
/// archive can never expand into unbounded disk use.
pub const DEFAULT_MAX_ARCHIVE_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
/// Default ceiling for the number of tar entries in one account archive.
pub const DEFAULT_MAX_ARCHIVE_ENTRIES: usize = 10_000;
/// Upper bound accepted for `accounts.max_archive_upload_bytes`.
pub const MAX_ARCHIVE_UPLOAD_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Upper bound accepted for `accounts.max_archive_expanded_bytes`.
pub const MAX_ARCHIVE_EXPANDED_LIMIT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Upper bound accepted for `accounts.max_archive_entries`.
pub const MAX_ARCHIVE_ENTRY_LIMIT: usize = 100_000;
/// Smallest limit operators may configure for either archive byte ceiling.
pub const MIN_ARCHIVE_LIMIT_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub site: SiteSettings,
    pub server: ServerSettings,
    pub accounts: AccountSettings,
    pub posts: PostSettings,
    pub media: MediaSettings,
    pub tor: TorSettings,
    pub moderation: ModerationSettings,
    pub admin: AdminSettings,
    #[serde(default)]
    pub backup: BackupSettings,
    #[serde(default)]
    pub storage: StorageSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageSettings {
    pub min_free_bytes: u64,
    pub max_upload_bytes: u64,
    pub max_user_upload_bytes: u64,
}
impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            min_free_bytes: 512 * 1024 * 1024,
            max_upload_bytes: 0,
            max_user_upload_bytes: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteSettings {
    pub name: String,
}

impl Default for SiteSettings {
    fn default() -> Self {
        Self {
            name: "RustPost".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub public_url: String,
    pub cookie_secure: bool,
    pub trusted_proxy_cidrs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSettings {
    pub registration_enabled: bool,
    #[serde(default)]
    pub registration_captcha_enabled: bool,
    pub anonymous_mode_enabled: bool,
    pub min_password_length: usize,
    pub max_username_len: usize,
    pub max_display_name_len: usize,
    pub max_bio_len: usize,
    pub allow_profile_banners: bool,
    pub allow_profile_pictures: bool,
    /// Days an account remains recoverable after requesting deletion. A value
    /// of zero finalizes deletion immediately.
    #[serde(default = "default_deletion_grace_period_days")]
    pub deletion_grace_period_days: u64,
    /// Compressed-size ceiling for account archives, in bytes. Applies to the
    /// import upload and to export output. Independent of the expanded limit.
    #[serde(default = "default_max_archive_upload_bytes")]
    pub max_archive_upload_bytes: u64,
    /// Maximum total decompressed media bytes accepted from one account
    /// archive, in bytes. Checked incrementally while extracting.
    #[serde(default = "default_max_archive_expanded_bytes")]
    pub max_archive_expanded_bytes: u64,
    /// Maximum number of tar entries accepted in one account archive.
    #[serde(default = "default_max_archive_entries")]
    pub max_archive_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostSettings {
    pub max_text_chars: usize,
    #[serde(default = "default_post_edit_window_seconds")]
    pub post_edit_window_seconds: u64,
    #[serde(default = "default_post_delete_recovery_seconds")]
    pub post_delete_recovery_seconds: u64,
    pub max_images_per_post: usize,
    pub max_videos_per_post: usize,
    pub max_media_per_post: usize,
    pub allow_reposts: bool,
    pub allow_replies: bool,
    pub allow_likes: bool,
    pub allow_bookmarks: bool,
    pub allow_hashtags: bool,
    pub allow_mentions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSettings {
    pub ffmpeg_path: String,
    pub convert_images_to_webp: bool,
    pub convert_videos_to_webm: bool,
    pub keep_original_uploads: bool,
    #[serde(default = "default_true")]
    pub nsfw_blur_enabled: bool,
    pub max_image_size: u64,
    pub max_video_size: u64,
    pub generate_video_thumbnails: bool,
    pub allowed_image_mime_types: Vec<String>,
    pub allowed_video_mime_types: Vec<String>,
    pub webp_quality: u8,
    pub vp9_crf: u8,
    pub vp9_deadline: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorSettings {
    pub enabled: bool,
    pub tor_only: bool,
    pub data_dir: String,
    pub onion_service_name: String,
    #[serde(default)]
    pub display_onion_address: String,
    pub bootstrap_timeout_secs: u64,
    pub max_concurrent_streams: usize,
    pub include_tor_keys_in_backups_by_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModerationSettings {
    pub posts_per_minute: i64,
    pub replies_per_minute: i64,
    pub reposts_per_minute: i64,
    pub account_creations_per_ip_per_day: i64,
    pub failed_login_attempts_per_15m: i64,
    pub anonymous_posts_per_ip_per_hour: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSettings {
    pub create_admin_on_first_boot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub backup_dir: String,
    #[serde(default)]
    pub automatic_enabled: bool,
    #[serde(default = "default_automatic_interval_minutes")]
    pub automatic_interval_minutes: u64,
    #[serde(default = "default_retention_keep_last")]
    pub retention_keep_last: usize,
    #[serde(default = "default_retention_max_age_days")]
    pub retention_max_age_days: u64,
    #[serde(default)]
    pub automatic_include_tor_keys: bool,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            backup_dir: "backups".to_owned(),
            automatic_enabled: false,
            automatic_interval_minutes: default_automatic_interval_minutes(),
            retention_keep_last: default_retention_keep_last(),
            retention_max_age_days: default_retention_max_age_days(),
            automatic_include_tor_keys: false,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            site: SiteSettings::default(),
            server: ServerSettings {
                host: "127.0.0.1".to_owned(),
                port: 8080,
                public_url: String::new(),
                cookie_secure: false,
                trusted_proxy_cidrs: vec!["127.0.0.1/32".to_owned(), "::1/128".to_owned()],
            },
            accounts: AccountSettings {
                registration_enabled: true,
                registration_captcha_enabled: false,
                anonymous_mode_enabled: false,
                min_password_length: 10,
                max_username_len: 32,
                max_display_name_len: 64,
                max_bio_len: 240,
                allow_profile_banners: true,
                allow_profile_pictures: true,
                deletion_grace_period_days: DEFAULT_DELETION_GRACE_PERIOD_DAYS,
                max_archive_upload_bytes: DEFAULT_MAX_ARCHIVE_UPLOAD_BYTES,
                max_archive_expanded_bytes: DEFAULT_MAX_ARCHIVE_EXPANDED_BYTES,
                max_archive_entries: DEFAULT_MAX_ARCHIVE_ENTRIES,
            },
            storage: StorageSettings::default(),
            posts: PostSettings {
                max_text_chars: 280,
                post_edit_window_seconds: DEFAULT_POST_EDIT_WINDOW_SECONDS,
                post_delete_recovery_seconds: 30,
                max_images_per_post: 4,
                max_videos_per_post: 1,
                max_media_per_post: 4,
                allow_reposts: true,
                allow_replies: true,
                allow_likes: true,
                allow_bookmarks: true,
                allow_hashtags: true,
                allow_mentions: true,
            },
            media: MediaSettings {
                ffmpeg_path: "ffmpeg".to_owned(),
                convert_images_to_webp: true,
                convert_videos_to_webm: true,
                keep_original_uploads: false,
                nsfw_blur_enabled: true,
                max_image_size: 52_428_800,
                max_video_size: 157_286_400,
                generate_video_thumbnails: true,
                allowed_image_mime_types: vec![
                    "image/jpeg".to_owned(),
                    "image/png".to_owned(),
                    "image/gif".to_owned(),
                    "image/webp".to_owned(),
                ],
                allowed_video_mime_types: vec![
                    "video/mp4".to_owned(),
                    "video/webm".to_owned(),
                    "video/quicktime".to_owned(),
                ],
                webp_quality: 82,
                vp9_crf: 32,
                vp9_deadline: "good".to_owned(),
            },
            tor: TorSettings {
                enabled: false,
                tor_only: false,
                data_dir: "tor".to_owned(),
                onion_service_name: "microblog".to_owned(),
                display_onion_address: String::new(),
                bootstrap_timeout_secs: 120,
                max_concurrent_streams: 512,
                include_tor_keys_in_backups_by_default: false,
            },
            moderation: ModerationSettings {
                posts_per_minute: 5,
                replies_per_minute: 10,
                reposts_per_minute: 10,
                account_creations_per_ip_per_day: 3,
                failed_login_attempts_per_15m: 10,
                anonymous_posts_per_ip_per_hour: 10,
            },
            admin: AdminSettings {
                create_admin_on_first_boot: true,
            },
            backup: BackupSettings::default(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.validate_network_and_media()?;
        let site_name = self.site.name.trim();
        if site_name != self.site.name {
            anyhow::bail!("site.name must not contain surrounding whitespace");
        }
        if self.site.name.chars().any(char::is_control) {
            anyhow::bail!("site.name must not contain control characters");
        }
        validate_relative_path(&self.tor.data_dir, "tor.data_dir")?;
        validate_relative_path(&self.backup.backup_dir, "backup.backup_dir")?;
        if self.backup.automatic_interval_minutes == 0 {
            anyhow::bail!("backup.automatic_interval_minutes must be at least 1");
        }
        if self.backup.retention_keep_last == 0 {
            anyhow::bail!("backup.retention_keep_last must be at least 1");
        }
        if self.backup.retention_keep_last > 10_000 {
            anyhow::bail!("backup.retention_keep_last is too large");
        }
        if self.backup.retention_max_age_days > 3_650 {
            anyhow::bail!("backup.retention_max_age_days must be 3650 days or less");
        }
        if self.tor.tor_only && !self.tor.enabled {
            anyhow::bail!("tor.tor_only requires tor.enabled");
        }
        if self.tor.include_tor_keys_in_backups_by_default {
            anyhow::bail!(
                "tor.include_tor_keys_in_backups_by_default must remain false; use an explicit include-Tor-keys backup option"
            );
        }
        validate_onion_service_name(&self.tor.onion_service_name)?;
        validate_display_onion_address(&self.tor.display_onion_address)?;
        anyhow::ensure!(
            self.storage.min_free_bytes <= i64::MAX.unsigned_abs()
                && self.storage.max_upload_bytes <= i64::MAX.unsigned_abs()
                && self.storage.max_user_upload_bytes <= i64::MAX.unsigned_abs(),
            "storage limits must fit in a signed 64-bit byte count"
        );
        validate_post_edit_window(self.posts.post_edit_window_seconds)?;
        anyhow::ensure!(
            self.posts.post_delete_recovery_seconds <= 300,
            "posts.post_delete_recovery_seconds must be 300 or less"
        );
        if self.accounts.deletion_grace_period_days > MAX_DELETION_GRACE_PERIOD_DAYS {
            anyhow::bail!(
                "accounts.deletion_grace_period_days must be {MAX_DELETION_GRACE_PERIOD_DAYS} days or less"
            );
        }
        if self.accounts.max_archive_upload_bytes < MIN_ARCHIVE_LIMIT_BYTES
            || self.accounts.max_archive_upload_bytes > MAX_ARCHIVE_UPLOAD_LIMIT_BYTES
        {
            anyhow::bail!(
                "accounts.max_archive_upload_bytes must be between {MIN_ARCHIVE_LIMIT_BYTES} and {MAX_ARCHIVE_UPLOAD_LIMIT_BYTES} bytes"
            );
        }
        if self.accounts.max_archive_expanded_bytes < MIN_ARCHIVE_LIMIT_BYTES
            || self.accounts.max_archive_expanded_bytes > MAX_ARCHIVE_EXPANDED_LIMIT_BYTES
        {
            anyhow::bail!(
                "accounts.max_archive_expanded_bytes must be between {MIN_ARCHIVE_LIMIT_BYTES} and {MAX_ARCHIVE_EXPANDED_LIMIT_BYTES} bytes"
            );
        }
        if self.accounts.max_archive_entries == 0
            || self.accounts.max_archive_entries > MAX_ARCHIVE_ENTRY_LIMIT
        {
            anyhow::bail!(
                "accounts.max_archive_entries must be between 1 and {MAX_ARCHIVE_ENTRY_LIMIT}"
            );
        }
        Ok(())
    }
    fn validate_network_and_media(&self) -> anyhow::Result<()> {
        self.server.listener_address()?;
        if !self.server.public_url.is_empty() {
            let url: axum::http::Uri = self.server.public_url.parse().map_err(|_| {
                anyhow::anyhow!("server.public_url must be an absolute HTTP(S) URL")
            })?;
            if !matches!(url.scheme_str(), Some("http" | "https"))
                || url
                    .authority()
                    .is_none_or(|host| host.as_str().contains('@'))
            {
                anyhow::bail!(
                    "server.public_url must be an absolute HTTP(S) URL without credentials"
                );
            }
        }
        for cidr in &self.server.trusted_proxy_cidrs {
            let (address, prefix) = cidr.split_once('/').unwrap_or((cidr, ""));
            let address: std::net::IpAddr = address.parse().map_err(|_| {
                anyhow::anyhow!(
                    "server.trusted_proxy_cidrs must contain valid IP addresses or CIDRs"
                )
            })?;
            if !prefix.is_empty() {
                let bits: u8 = prefix.parse().map_err(|_| {
                    anyhow::anyhow!("server.trusted_proxy_cidrs contains an invalid prefix")
                })?;
                if bits > if address.is_ipv4() { 32 } else { 128 } {
                    anyhow::bail!("server.trusted_proxy_cidrs contains an out-of-range prefix");
                }
            } else if cidr.contains('/') {
                anyhow::bail!("server.trusted_proxy_cidrs contains an empty prefix");
            }
        }
        if self.media.webp_quality > 100 {
            anyhow::bail!("media.webp_quality must be 0–100");
        }
        if self.media.vp9_crf > 63 {
            anyhow::bail!("media.vp9_crf must be 0–63");
        }
        self.media.vp9_deadline.parse::<VideoEncodingSpeed>()?;
        for (key, kind, types) in [
            (
                "media.allowed_image_mime_types",
                MediaKind::Image,
                &self.media.allowed_image_mime_types,
            ),
            (
                "media.allowed_video_mime_types",
                MediaKind::Video,
                &self.media.allowed_video_mime_types,
            ),
        ] {
            let mut seen = std::collections::BTreeSet::new();
            for mime in types {
                anyhow::ensure!(
                    MediaKind::sniffable(mime) == Some(kind),
                    "{key} must use supported lowercase MIME types beginning with {}/",
                    kind.as_str()
                );
                anyhow::ensure!(
                    seen.insert(mime),
                    "{key} must list each MIME type only once"
                );
            }
        }
        let streams = self.tor.max_concurrent_streams;
        if streams == 0
            || u32::try_from(streams).is_err()
            || streams > tokio::sync::Semaphore::MAX_PERMITS
        {
            anyhow::bail!(
                "tor.max_concurrent_streams must be positive and fit the runtime stream limit"
            );
        }
        if !(1..=3600).contains(&self.tor.bootstrap_timeout_secs) {
            anyhow::bail!("tor.bootstrap_timeout_secs must be between 1 and 3600 seconds");
        }
        Ok(())
    }
}

#[test]
fn media_lists_have_the_same_rules_in_config_and_admin() -> anyhow::Result<()> {
    use crate::admin::{
        DeepSettingsField as Field, DeepSettingsForm, parse_deep_settings_form, write_deep_settings,
    };
    use anyhow::Context as _;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.toml");
    let current = Settings::default();
    let original = toml::to_string(&current)?;
    let image = Field::AllowedImageMimeTypes;
    let video = Field::AllowedVideoMimeTypes;
    for (images, videos, invalid) in [
        (
            current.media.allowed_image_mime_types.join("\n").as_str(),
            current.media.allowed_video_mime_types.join("\n").as_str(),
            None,
        ),
        ("", "", None),
        ("image/bmp\nimage/jpeg", "video/mpeg", None),
        ("Image/png", "", Some(image)),
        ("", "video/MP4", Some(video)),
        ("image/png\nimage/png", "", Some(image)),
        ("image/png", "image/png", Some(video)),
        ("video/webm", "video/webm", Some(image)),
        ("video/mp4", "", Some(image)),
        ("", "text/markdown", Some(video)),
        ("image//png", "", Some(image)),
        ("", "video/", Some(video)),
        ("image/not-sniffable", "", Some(image)),
    ] {
        let mut candidate = current.clone();
        candidate.media.allowed_image_mime_types = images.lines().map(str::to_owned).collect();
        candidate.media.allowed_video_mime_types = videos.lines().map(str::to_owned).collect();
        let raw = toml::to_string(&candidate)?;
        fs::write(&path, &raw)?;
        let cli = Config::load(Some(dir.path()), None, true);
        assert_eq!(fs::read_to_string(&path)?, raw);

        fs::write(&path, &original)?;
        let form = DeepSettingsForm::from_settings(&candidate);
        let admin = parse_deep_settings_form(&form, &current);
        let saved = write_deep_settings(&path, &candidate);
        if let Some(field) = invalid {
            let key = format!("media.{}", field.toml_key());
            assert!(
                cli.err()
                    .context("CLI accepted invalid MIME list")?
                    .to_string()
                    .contains(&key)
            );
            assert!(
                admin
                    .err()
                    .context("admin accepted invalid MIME list")?
                    .to_string()
                    .contains(field.label())
            );
            assert!(
                saved
                    .err()
                    .context("saved invalid MIME list")?
                    .to_string()
                    .contains(&key)
            );
            assert_eq!(fs::read_to_string(&path)?, original);
        } else {
            cli?;
            let values = admin?;
            saved?;
            let stored = Settings::load(&path)?;
            assert_eq!(
                stored.media.allowed_image_mime_types,
                values.allowed_image_mime_types
            );
            assert_eq!(
                stored.media.allowed_video_mime_types,
                values.allowed_video_mime_types
            );
        }
    }
    Ok(())
}

#[test]
fn generated_network_help_preserves_default_settings() -> anyhow::Result<()> {
    let template = default_settings_toml();
    let generated: Settings = toml::from_str(&template)?;
    generated.validate()?;
    assert_eq!(
        toml::Value::try_from(&generated)?,
        toml::Value::try_from(Settings::default())?
    );
    for phrase in [
        "terminal display only",
        "links remain relative",
        "direct peer",
        "X-Forwarded-Proto",
        "X-Forwarded-For",
        "Onion requests ignore",
        "Must remain blank",
        "running Arti service",
    ] {
        assert!(template.contains(phrase), "missing help about {phrase}");
    }
    assert!(!template.contains("used for absolute links"));
    Ok(())
}

#[test]
fn tor_stream_limit_must_fit_arti_and_the_runtime() {
    let mut settings = Settings::default();
    let maximum = usize::try_from(u32::MAX)
        .unwrap_or(usize::MAX)
        .min(tokio::sync::Semaphore::MAX_PERMITS);
    settings.tor.max_concurrent_streams = maximum;
    assert!(settings.validate().is_ok());
    for invalid in [0, maximum + 1, usize::MAX] {
        settings.tor.max_concurrent_streams = invalid;
        assert!(settings.validate().is_err());
    }
}

const fn default_post_edit_window_seconds() -> u64 {
    DEFAULT_POST_EDIT_WINDOW_SECONDS
}

const fn default_deletion_grace_period_days() -> u64 {
    DEFAULT_DELETION_GRACE_PERIOD_DAYS
}

const fn default_max_archive_upload_bytes() -> u64 {
    DEFAULT_MAX_ARCHIVE_UPLOAD_BYTES
}

const fn default_max_archive_expanded_bytes() -> u64 {
    DEFAULT_MAX_ARCHIVE_EXPANDED_BYTES
}

const fn default_max_archive_entries() -> usize {
    DEFAULT_MAX_ARCHIVE_ENTRIES
}

fn validate_post_edit_window(seconds: u64) -> anyhow::Result<()> {
    if seconds > MAX_POST_EDIT_WINDOW_SECONDS {
        anyhow::bail!(
            "posts.post_edit_window_seconds must be {MAX_POST_EDIT_WINDOW_SECONDS} seconds or less"
        );
    }
    Ok(())
}

pub fn write_default_if_missing(path: &Path) -> anyhow::Result<()> {
    if path.try_exists()? {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let settings = default_settings_toml();
    fs::File::create_new(path)?.write_all(settings.as_bytes())?;
    Ok(())
}

fn default_settings_toml() -> String {
    let settings = Settings::default();

    format!(
        r#"# RustPost settings
# Generated with conservative defaults. Edit values as needed, keep key names intact,
# and restart RustPost after changing this file.

# Site identity

[site]
# Display name shown in the page title, header, footer, and user-facing copy.
name = {site_name}


# HTTP listener and public access

[server]
# Address RustPost listens on. 127.0.0.1 is safest behind a reverse proxy.
host = {server_host}

# HTTP port for the RustPost listener.
port = {server_port}

# Optional HTTP(S) URL without credentials for terminal display only.
# Site links remain relative. This value does not configure proxy trust or routing.
public_url = {public_url}

# Set true for HTTPS origin checks and Secure session cookies when no trusted
# X-Forwarded-Proto is supplied. Onion requests use HTTP regardless of this setting.
cookie_secure = {cookie_secure}

# List only trusted proxy IPs or CIDRs. Only a listed direct peer can supply
# X-Forwarded-Proto (http or https) and X-Forwarded-For. RustPost reads the
# client address chain from right to left, skipping trusted proxies.
# Onion requests ignore both headers, even from a trusted loopback address.
trusted_proxy_cidrs = {trusted_proxy_cidrs}


# Accounts and profiles

[accounts]
# Allow visitors to create accounts from the web UI.
registration_enabled = {registration_enabled}

# Require a CAPTCHA challenge on account creation. Login is not affected.
registration_captcha_enabled = {registration_captcha_enabled}

# Allow posting without accounts. Rate limits are keyed by client IP.
anonymous_mode_enabled = {anonymous_mode_enabled}

# Minimum account password length. Recommended default is 10.
min_password_length = {min_password_length}

# Maximum username length in characters. Usernames are also format-validated.
max_username_len = {max_username_len}

# Maximum display-name length in characters.
max_display_name_len = {max_display_name_len}

# Maximum profile bio length in characters.
max_bio_len = {max_bio_len}

# Allow users to upload profile banner images.
allow_profile_banners = {allow_profile_banners}

# Allow users to upload profile picture images.
allow_profile_pictures = {allow_profile_pictures}

# Days an account stays recoverable after deletion is requested. Set to 0 to
# delete immediately after password confirmation.
deletion_grace_period_days = {deletion_grace_period_days}

# SECURITY: Maximum compressed size in bytes of one account archive. Applies to
# the /settings/import upload and to exported archives. Independent of the
# expanded limit below, so this value never controls decompressed content.
max_archive_upload_bytes = {max_archive_upload_bytes}

# SECURITY: Maximum total decompressed media bytes accepted when importing one
# account archive. Enforced incrementally during extraction.
max_archive_expanded_bytes = {max_archive_expanded_bytes}

# SECURITY: Maximum number of entries accepted in one account archive.
max_archive_entries = {max_archive_entries}


# Posts and interactions

[posts]
# Maximum post text length in characters.
max_text_chars = {max_text_chars}

# Seconds after creation that a user may edit their own post. Set to 0 to disable editing.
post_edit_window_seconds = {post_edit_window_seconds}

# Seconds to undo your own post deletion (0 disables, maximum 300). Admin removals are final.
post_delete_recovery_seconds = {post_delete_recovery_seconds}

# Maximum image attachments allowed on one post.
max_images_per_post = {max_images_per_post}

# Maximum video attachments allowed on one post.
max_videos_per_post = {max_videos_per_post}

# Maximum total media attachments allowed on one post.
max_media_per_post = {max_media_per_post}

# Allow new reposts and quote posts. Existing reposts can still be removed.
allow_reposts = {allow_reposts}

# Allow replies, including drafts and scheduled publication. Existing replies stay readable.
allow_replies = {allow_replies}

# Allow new likes. Existing likes can still be removed.
allow_likes = {allow_likes}

# Allow new bookmarks. Existing bookmarks can still be removed.
allow_bookmarks = {allow_bookmarks}

# Link hashtag text to hashtag feeds.
allow_hashtags = {allow_hashtags}

# Link @mentions to user profiles.
allow_mentions = {allow_mentions}


# Uploads and media processing

[media]
# ffmpeg executable name or path used for media conversion and thumbnails.
ffmpeg_path = {ffmpeg_path}

# Convert uploaded images to WebP when ffmpeg supports the input.
convert_images_to_webp = {convert_images_to_webp}

# Convert uploaded videos to WebM/VP9 when ffmpeg supports the input.
convert_videos_to_webm = {convert_videos_to_webm}

# SECURITY: Keep original uploaded files after conversion.
# false reduces stored untrusted file formats.
keep_original_uploads = {keep_original_uploads}

# Blur media that users or admins mark as NSFW. Safe default is true.
nsfw_blur_enabled = {nsfw_blur_enabled}

# SECURITY: Maximum accepted image upload size in bytes. Default is 50 MiB.
max_image_size = {max_image_size}

# SECURITY: Maximum accepted video upload size in bytes. Default is 150 MiB.
max_video_size = {max_video_size}

# Reserved for compatibility. RustPost does not currently generate video poster images.
generate_video_thumbnails = {generate_video_thumbnails}

# SECURITY: Accepted image MIME types after content sniffing.
# Do not add wildcard or scriptable formats.
allowed_image_mime_types = {allowed_image_mime_types}

# SECURITY: Accepted video MIME types after content sniffing.
allowed_video_mime_types = {allowed_video_mime_types}

# WebP image quality. Recommended default is 82.
webp_quality = {webp_quality}

# VP9 quality. Recommended default is 32; lower means higher quality and larger files.
vp9_crf = {vp9_crf}

# VP9 encoder deadline. Typical values are "good", "best", or "realtime".
vp9_deadline = {vp9_deadline}


# Tor onion service

[tor]
# Start the embedded Arti onion service. If bootstrap fails, the public HTTP
# listener stays available unless tor_only is enabled.
enabled = {tor_enabled}

# Disable the public HTTP listener. Requires tor.enabled = true.
# In this mode RustPost stops if Arti cannot start.
tor_only = {tor_only}

# Relative directory for Tor state under the RustPost data directory.
data_dir = {tor_data_dir}

# Local Arti nickname. Changing it selects a different identity on restart.
onion_service_name = {onion_service_name}

# Legacy field. Must remain blank. RustPost displays the address supplied
# by the running Arti service.
display_onion_address = {display_onion_address}

# Seconds allowed for Arti bootstrap in either mode, from 1 to 3600.
bootstrap_timeout_secs = {bootstrap_timeout_secs}

# Positive limit for streams per circuit and for all concurrent forwarding tasks.
# Must fit both the 32-bit Arti limit and the runtime limit.
max_concurrent_streams = {max_concurrent_streams}

# Deprecated compatibility setting. Must remain false; Tor keys are included
# only with an explicit backup option.
include_tor_keys_in_backups_by_default = {include_tor_keys_in_backups_by_default}


# Rate limits

[moderation]
# Posts allowed per authenticated user per minute.
posts_per_minute = {posts_per_minute}

# Replies allowed per authenticated user per minute.
replies_per_minute = {replies_per_minute}

# Reposts allowed per authenticated user per minute.
reposts_per_minute = {reposts_per_minute}

# Account creations allowed per client IP per day.
account_creations_per_ip_per_day = {account_creations_per_ip_per_day}

# Failed login attempts allowed per client IP per 15 minutes. Password reset
# attempts have a separate count with the same limit.
failed_login_attempts_per_15m = {failed_login_attempts_per_15m}

# Anonymous posts allowed per client IP per hour.
anonymous_posts_per_ip_per_hour = {anonymous_posts_per_ip_per_hour}


# Administration

[admin]
# SECURITY: Create the first admin account during first boot.
# Disable after initial setup if you want manual admin provisioning only.
create_admin_on_first_boot = {create_admin_on_first_boot}


# Storage guardrails. Quotas count logical uploaded bytes, including drafts and duplicate uploads.
[storage]
# Free-space admission target, not a reservation; concurrent work may consume the same capacity.
# 0 disables the filesystem check.
min_free_bytes = {storage_min_free_bytes}
# Instance and per-account upload quotas. 0 means unlimited.
max_upload_bytes = {storage_max_upload_bytes}
max_user_upload_bytes = {storage_max_user_upload_bytes}

# Backups

[backup]
# Enable the built-in tar backup command.
enabled = {backup_enabled}

# SECURITY: Relative directory for backup archives under the RustPost data directory.
backup_dir = {backup_dir}

# Create scheduled automatic backups. Manual backups remain available when backup.enabled is true.
automatic_enabled = {backup_automatic_enabled}

# Interval between automatic backup attempts. The scheduler checks periodically and runs when due.
automatic_interval_minutes = {backup_automatic_interval_minutes}

# Always keep at least this many newest automatic backups, regardless of age.
# Manual and pre-restore backups are never pruned.
retention_keep_last = {backup_retention_keep_last}

# Remove only additional automatic backups older than this many days.
# Set 0 to keep all automatic backups. Monitor free space as archives accumulate.
retention_max_age_days = {backup_retention_max_age_days}

# SECURITY: Include onion service keys in automatic backups.
# Keep false unless automatic backup storage is encrypted and access-controlled.
automatic_include_tor_keys = {backup_automatic_include_tor_keys}
"#,
        storage_min_free_bytes = settings.storage.min_free_bytes,
        storage_max_upload_bytes = settings.storage.max_upload_bytes,
        storage_max_user_upload_bytes = settings.storage.max_user_upload_bytes,
        site_name = toml_string(&settings.site.name),
        server_host = toml_string(&settings.server.host),
        server_port = settings.server.port,
        public_url = toml_string(&settings.server.public_url),
        cookie_secure = settings.server.cookie_secure,
        trusted_proxy_cidrs = toml_string_array(&settings.server.trusted_proxy_cidrs),
        registration_enabled = settings.accounts.registration_enabled,
        registration_captcha_enabled = settings.accounts.registration_captcha_enabled,
        anonymous_mode_enabled = settings.accounts.anonymous_mode_enabled,
        min_password_length = settings.accounts.min_password_length,
        max_username_len = settings.accounts.max_username_len,
        max_display_name_len = settings.accounts.max_display_name_len,
        max_bio_len = settings.accounts.max_bio_len,
        allow_profile_banners = settings.accounts.allow_profile_banners,
        allow_profile_pictures = settings.accounts.allow_profile_pictures,
        deletion_grace_period_days = settings.accounts.deletion_grace_period_days,
        max_archive_upload_bytes = settings.accounts.max_archive_upload_bytes,
        max_archive_expanded_bytes = settings.accounts.max_archive_expanded_bytes,
        max_archive_entries = settings.accounts.max_archive_entries,
        max_text_chars = settings.posts.max_text_chars,
        post_edit_window_seconds = settings.posts.post_edit_window_seconds,
        post_delete_recovery_seconds = settings.posts.post_delete_recovery_seconds,
        max_images_per_post = settings.posts.max_images_per_post,
        max_videos_per_post = settings.posts.max_videos_per_post,
        max_media_per_post = settings.posts.max_media_per_post,
        allow_reposts = settings.posts.allow_reposts,
        allow_replies = settings.posts.allow_replies,
        allow_likes = settings.posts.allow_likes,
        allow_bookmarks = settings.posts.allow_bookmarks,
        allow_hashtags = settings.posts.allow_hashtags,
        allow_mentions = settings.posts.allow_mentions,
        ffmpeg_path = toml_string(&settings.media.ffmpeg_path),
        convert_images_to_webp = settings.media.convert_images_to_webp,
        convert_videos_to_webm = settings.media.convert_videos_to_webm,
        keep_original_uploads = settings.media.keep_original_uploads,
        nsfw_blur_enabled = settings.media.nsfw_blur_enabled,
        max_image_size = settings.media.max_image_size,
        max_video_size = settings.media.max_video_size,
        generate_video_thumbnails = settings.media.generate_video_thumbnails,
        allowed_image_mime_types = toml_string_array(&settings.media.allowed_image_mime_types),
        allowed_video_mime_types = toml_string_array(&settings.media.allowed_video_mime_types),
        webp_quality = settings.media.webp_quality,
        vp9_crf = settings.media.vp9_crf,
        vp9_deadline = toml_string(&settings.media.vp9_deadline),
        tor_enabled = settings.tor.enabled,
        tor_only = settings.tor.tor_only,
        tor_data_dir = toml_string(&settings.tor.data_dir),
        onion_service_name = toml_string(&settings.tor.onion_service_name),
        display_onion_address = toml_string(&settings.tor.display_onion_address),
        bootstrap_timeout_secs = settings.tor.bootstrap_timeout_secs,
        max_concurrent_streams = settings.tor.max_concurrent_streams,
        include_tor_keys_in_backups_by_default =
            settings.tor.include_tor_keys_in_backups_by_default,
        posts_per_minute = settings.moderation.posts_per_minute,
        replies_per_minute = settings.moderation.replies_per_minute,
        reposts_per_minute = settings.moderation.reposts_per_minute,
        account_creations_per_ip_per_day = settings.moderation.account_creations_per_ip_per_day,
        failed_login_attempts_per_15m = settings.moderation.failed_login_attempts_per_15m,
        anonymous_posts_per_ip_per_hour = settings.moderation.anonymous_posts_per_ip_per_hour,
        create_admin_on_first_boot = settings.admin.create_admin_on_first_boot,
        backup_enabled = settings.backup.enabled,
        backup_dir = toml_string(&settings.backup.backup_dir),
        backup_automatic_enabled = settings.backup.automatic_enabled,
        backup_automatic_interval_minutes = settings.backup.automatic_interval_minutes,
        backup_retention_keep_last = settings.backup.retention_keep_last,
        backup_retention_max_age_days = settings.backup.retention_max_age_days,
        backup_automatic_include_tor_keys = settings.backup.automatic_include_tor_keys,
    )
}

fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

fn toml_string_array(values: &[String]) -> String {
    if values.is_empty() {
        return "[]".to_owned();
    }

    let mut output = "[\n".to_owned();
    for value in values {
        output.push_str("    ");
        output.push_str(&toml_string(value));
        output.push_str(",\n");
    }
    output.push(']');
    output
}

pub fn validate_relative_path(value: &str, field: &str) -> anyhow::Result<()> {
    let path = Path::new(value);
    if value.is_empty() || path.is_absolute() {
        anyhow::bail!("{field} must be a relative path");
    }
    if path
        .components()
        .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        anyhow::bail!("{field} must not contain traversal or prefixes");
    }
    Ok(())
}

fn validate_onion_service_name(value: &str) -> anyhow::Result<()> {
    let name = value.trim();
    if name != value {
        anyhow::bail!("tor.onion_service_name must not contain surrounding whitespace");
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        anyhow::bail!(
            "tor.onion_service_name must contain only ASCII letters, numbers, '-' or '_'"
        );
    }
    Ok(())
}

fn validate_display_onion_address(value: &str) -> anyhow::Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "tor.display_onion_address must remain blank. The running Arti service supplies the address."
    )
}

const fn default_true() -> bool {
    true
}

const fn default_automatic_interval_minutes() -> u64 {
    1_440
}

const fn default_retention_keep_last() -> usize {
    10
}

const fn default_retention_max_age_days() -> u64 {
    30
}

/// `FFmpeg` VP9 deadline choices, shared by configuration validation and admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoEncodingSpeed {
    Best,
    Good,
    Realtime,
}
impl VideoEncodingSpeed {
    pub const ALL: [Self; 3] = [Self::Best, Self::Good, Self::Realtime];
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::Good => "good",
            Self::Realtime => "realtime",
        }
    }
}
impl std::str::FromStr for VideoEncodingSpeed {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|speed| speed.as_str() == value)
            .ok_or_else(|| anyhow::anyhow!("media.vp9_deadline must be best, good or realtime"))
    }
}

impl ServerSettings {
    /// Validated listener address, preserving bracketed IPv6 TOML compatibility.
    ///
    /// # Errors
    /// Returns an error if the host is not an IPv4 or IPv6 address.
    pub fn listener_address(&self) -> anyhow::Result<std::net::SocketAddr> {
        let host = self
            .host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(&self.host);
        let ip = host
            .parse::<std::net::IpAddr>()
            .map_err(|_| anyhow::anyhow!("server.host must be an IP address"))?;
        Ok(std::net::SocketAddr::new(ip, self.port))
    }
}

const fn default_post_delete_recovery_seconds() -> u64 {
    30
}

/// Validated settings paired with the effective paths for one invocation.
/// Keep the serialized settings independent of CLI overrides and process state.
pub(crate) struct Config {
    pub paths: RuntimePaths,
    pub settings: Settings,
}

impl Config {
    pub(crate) fn load(
        data_dir: Option<&Path>,
        config_path: Option<std::path::PathBuf>,
        check_only: bool,
    ) -> anyhow::Result<Self> {
        let mut paths = RuntimePaths::discover(data_dir)?;
        if let Some(path) = config_path {
            paths.settings_path = path;
        }
        if check_only {
            crate::runtime::layout::inspect_only(&paths)?;
            return Self::read(paths);
        }
        crate::runtime::layout::setup(paths, |_| Ok(()))
    }

    pub(crate) fn read_or_default(paths: RuntimePaths) -> anyhow::Result<Self> {
        match fs::metadata(&paths.settings_path) {
            Ok(meta) if meta.is_file() => Self::read(paths),
            Ok(_) => anyhow::bail!("settings must be a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::configured(paths, Settings::default())
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn read(paths: RuntimePaths) -> anyhow::Result<Self> {
        let settings = Settings::load(&paths.settings_path)?;
        Self::configured(paths, settings)
    }

    fn configured(mut paths: RuntimePaths, settings: Settings) -> anyhow::Result<Self> {
        settings.validate()?;
        paths = paths
            .with_tor_data_dir(&settings.tor.data_dir)
            .with_backup_dir(&settings.backup.backup_dir);
        Ok(Self { paths, settings })
    }
}
