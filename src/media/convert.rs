//! Convert for the media subsystem.

use super::*;

/// # Errors
/// Returns an error if the database cannot update the media flag.
pub async fn set_media_nsfw(
    pool: &SqlitePool,
    media_ids: &[i64],
    is_nsfw: bool,
) -> anyhow::Result<()> {
    if media_ids.is_empty() {
        return Ok(());
    }
    let media_ids = media_ids.to_vec();
    pool.call(move |conn| {
        let tx = conn.transaction()?;
        for media_id in media_ids {
            let changed = tx.execute(
                "UPDATE media SET is_nsfw = ? WHERE id = ?",
                params![i64::from(is_nsfw), media_id],
            )?;
            if changed != 1 {
                anyhow::bail!("media attachment not found");
            }
        }
        tx.commit()?;
        Ok(())
    })
    .await
}

pub(super) const UNSUPPORTED: Rejection =
    Rejection::Invalid("unsupported media type; choose an image, video or .md file");

pub(super) fn classify(settings: &Settings, mime: &str, bytes: u64) -> anyhow::Result<MediaKind> {
    let media = &settings.media;
    let kind = MediaKind::sniffable(mime).ok_or(UNSUPPORTED)?;
    let (allowed, limit) = match kind {
        MediaKind::Image => (&media.allowed_image_mime_types, media.max_image_size),
        MediaKind::Video => (&media.allowed_video_mime_types, media.max_video_size),
        MediaKind::Markdown => anyhow::bail!(UNSUPPORTED),
    };
    anyhow::ensure!(allowed.iter().any(|entry| entry == mime), UNSUPPORTED);
    let subject = if kind == MediaKind::Image {
        "This image"
    } else {
        "This video"
    };
    anyhow::ensure!(bytes <= limit, Rejection::over_limit(subject, limit));
    Ok(kind)
}

#[test]
fn an_unvalidated_image_list_cannot_admit_a_video() {
    let mut settings = Settings::default();
    settings
        .media
        .allowed_image_mime_types
        .push("video/mp4".to_owned());
    settings.media.allowed_video_mime_types.clear();
    assert!(classify(&settings, "video/mp4", 1).is_err());
}

pub(super) async fn convert_or_original(
    settings: &Settings,
    paths: &RuntimePaths,
    ffmpeg: &FfmpegStatus,
    original: &Path,
    media_kind: MediaKind,
    original_mime: &str,
) -> StoredVariant {
    if !jobs::conversion_requested(settings, ffmpeg, media_kind) {
        return original_fallback(original, paths, original_mime, "original", "");
    }
    match convert(settings, paths, original, media_kind).await {
        Ok(variant) => variant,
        Err(error) => original_fallback(
            original,
            paths,
            original_mime,
            "fallback",
            &error.to_string(),
        ),
    }
}

async fn convert(
    settings: &Settings,
    paths: &RuntimePaths,
    original: &Path,
    kind: MediaKind,
) -> anyhow::Result<StoredVariant> {
    let (directory, mime) = match kind {
        MediaKind::Image => (&paths.uploads_images, "image/webp"),
        MediaKind::Video => (&paths.uploads_videos, "video/webm"),
        MediaKind::Markdown => anyhow::bail!("documents cannot be converted"),
    };
    let (path, _) = claim_media_path(paths, directory, kind, mime)?;
    let cleanup = StagedUploadGuard::new(path.clone());
    let public_path = public_upload_path(paths, &path)?;
    let stderr = if kind == MediaKind::Image {
        crate::ffmpeg::convert_image_to_webp(&settings.media, original, &path).await?
    } else {
        crate::ffmpeg::convert_video_to_webm(&settings.media, original, &path).await?
    };
    Ok(StoredVariant {
        cleanup,
        public_path,
        path,
        mime_type: mime.to_owned(),
        state: "converted".to_owned(),
        stderr,
    })
}

pub(super) fn original_fallback(
    original: &Path,
    paths: &RuntimePaths,
    mime: &str,
    state: &str,
    stderr: &str,
) -> StoredVariant {
    StoredVariant {
        cleanup: StagedUploadGuard::new(original.to_owned()),
        path: original.to_owned(),
        public_path: public_upload_path(paths, original).unwrap_or_else(|_| {
            let base = original
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("upload");
            format!("/uploads/originals/{base}")
        }),
        mime_type: mime.to_owned(),
        state: state.to_owned(),
        stderr: stderr.to_owned(),
    }
}

pub(super) fn stderr_summary_for_db(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}
