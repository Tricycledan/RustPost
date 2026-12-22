//! Uploaded documents are never converted or interpreted as post text.

use crate::config::Settings;
use crate::rejection::Rejection;
use std::path::Path;

pub const MIME: &str = "text/markdown";
pub const NOT_TEXT: &str = "Markdown attachments must be text";

pub fn is_markdown_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// Documents share the non-video byte and slot budgets. Never enlarge the
/// multipart body limit, even for an instance with smaller limits.
pub fn upload_limit(settings: &Settings) -> u64 {
    settings.media.max_image_size.min(1024 * 1024)
}

/// Markdown has no magic number. Require a plain .md name and reject known
/// binary signatures. Callers check binary controls as the bytes arrive.
/// Decoding is a separate reader decision.
pub fn validate(
    name: &str,
    bytes: u64,
    settings: &Settings,
    signature: Option<infer::Type>,
) -> anyhow::Result<()> {
    super::reject_path_tricks(name)?;
    anyhow::ensure!(
        is_markdown_name(name) && name.chars().count() <= 255,
        Rejection::Invalid("invalid Markdown filename; rename the file and try again")
    );
    anyhow::ensure!(
        bytes <= upload_limit(settings),
        Rejection::over_limit("This Markdown file", upload_limit(settings))
    );
    anyhow::ensure!(
        signature.is_none_or(|kind| matches!(
            kind.mime_type(),
            "text/html" | "text/xml" | "application/xml"
        )),
        Rejection::Invalid(NOT_TEXT)
    );
    Ok(())
}

pub fn has_binary_controls(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|b| b.is_ascii_control() && !matches!(b, b'\r' | b'\n' | b'\t'))
}
