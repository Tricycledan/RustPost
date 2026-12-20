//! Storage for the media subsystem.

use super::*;

pub(super) fn safe_stored_media_path(
    paths: &RuntimePaths,
    path: &Path,
    media_kind: MediaKind,
) -> bool {
    if !path.is_absolute() || has_parent_component(path) {
        return false;
    }
    allowed_roots(paths, media_kind).any(|root| path.starts_with(root))
}

pub(super) fn allowed_roots(
    paths: &RuntimePaths,
    kind: MediaKind,
) -> impl Iterator<Item = &PathBuf> {
    let converted = match kind {
        MediaKind::Image => Some(&paths.uploads_images),
        MediaKind::Video => Some(&paths.uploads_videos),
        MediaKind::Markdown => None,
    };
    converted
        .into_iter()
        .chain(std::iter::once(&paths.uploads_originals))
}

pub(super) async fn hash_file(path: &Path) -> anyhow::Result<String> {
    use tokio::io::AsyncReadExt as _;

    let mut file = tokio::fs::File::open(path).await?;
    let mut buffer = vec![0_u8; MEDIA_SNIFF_PREFIX_BYTES];
    let mut hasher = Sha256::new();
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(hasher.finalize().as_ref()))
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

/// Reserve one independent, opaque key per new managed file. Neither an
/// owner's filename nor a previous variant's key is an allocation input.
/// Imports write through the handle. Rename and ffmpeg callers close it and
/// arm their cleanup guard before yielding.
pub fn claim_media_path(
    paths: &RuntimePaths,
    directory: &Path,
    kind: MediaKind,
    mime: &str,
) -> anyhow::Result<(PathBuf, std::fs::File)> {
    let uploads = paths.data_dir.join("uploads");
    anyhow::ensure!(
        (allowed_roots(paths, kind).any(|root| root == directory)
            || (kind == MediaKind::Image && directory == paths.uploads_thumbs))
            && directory.parent() == Some(uploads.as_path())
            && std::fs::symlink_metadata(&uploads)?.is_dir()
            && std::fs::symlink_metadata(directory)?.is_dir(),
        "unsafe media upload directory"
    );
    claim_with(directory, kind, mime, Uuid::new_v4)
}

fn claim_with(
    directory: &Path,
    kind: MediaKind,
    mime: &str,
    mut next_key: impl FnMut() -> Uuid,
) -> anyhow::Result<(PathBuf, std::fs::File)> {
    let extension = safe_extension(mime, kind)?;
    for _ in 0..8 {
        let candidate = directory.join(format!("{}.{extension}", next_key().simple()));
        match std::fs::File::create_new(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("unable to reserve an unused media filename")
}

pub fn public_upload_path(paths: &RuntimePaths, path: &Path) -> anyhow::Result<String> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("media path has no file name"))?;
    if path.starts_with(&paths.uploads_originals) {
        return Ok(format!("/uploads/originals/{filename}"));
    }
    if path.starts_with(&paths.uploads_images) {
        return Ok(format!("/uploads/images/{filename}"));
    }
    if path.starts_with(&paths.uploads_videos) {
        return Ok(format!("/uploads/videos/{filename}"));
    }
    if path.starts_with(&paths.uploads_thumbs) {
        return Ok(format!("/uploads/thumbs/{filename}"));
    }
    anyhow::bail!("media path is outside upload directories");
}

pub(super) fn has_parent_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

pub fn reject_path_tricks(filename: &str) -> anyhow::Result<()> {
    let path = Path::new(filename);
    if path.is_absolute()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
        || filename.contains(':')
        || filename.chars().any(char::is_control)
    {
        anyhow::bail!("unsafe upload filename");
    }
    Ok(())
}

/// Only fixed extensions can reach a path. Preserve the historical fallback
/// extensions for additional formats recognized by the content probe.
fn safe_extension(mime: &str, kind: MediaKind) -> anyhow::Result<&'static str> {
    match (kind, mime) {
        (MediaKind::Image, "image/jpeg") => Ok("jpg"),
        (MediaKind::Image, "image/png") => Ok("png"),
        (MediaKind::Image, "image/gif") => Ok("gif"),
        (MediaKind::Image, "image/webp") => Ok("webp"),
        (MediaKind::Video, "video/webm") => Ok("webm"),
        (MediaKind::Video, "video/quicktime") => Ok("mov"),
        (MediaKind::Markdown, markdown::MIME) => Ok("md"),
        (MediaKind::Image, other)
            if other.starts_with("image/") && infer::is_mime_supported(other) =>
        {
            Ok("img")
        }
        (MediaKind::Video, other)
            if other.starts_with("video/") && infer::is_mime_supported(other) =>
        {
            Ok("mp4")
        }
        _ => anyhow::bail!("unsupported media type for upload path"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn new_claims_refuse_mismatched_and_redirected_directories() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
        std::fs::create_dir_all(&paths.uploads_videos)?;
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir(&outside)?;
        std::os::unix::fs::symlink(&outside, &paths.uploads_images)?;
        for root in [&paths.uploads_videos, &paths.uploads_images, &outside] {
            assert!(claim_media_path(&paths, root, MediaKind::Image, "image/png").is_err());
            assert_eq!(root.read_dir()?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn collision_retries_with_an_independent_key_and_never_overwrites() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let taken = Uuid::new_v4();
        let fresh = Uuid::new_v4();
        let existing = dir.path().join(format!("{}.png", taken.simple()));
        std::fs::write(&existing, b"existing")?;
        let mut first = Some(taken);
        let (claimed, _) = claim_with(dir.path(), MediaKind::Image, "image/png", || {
            first.take().unwrap_or(fresh)
        })?;
        assert_eq!(claimed, dir.path().join(format!("{}.png", fresh.simple())));
        assert_eq!(std::fs::metadata(claimed)?.len(), 0);
        let mut attempts = 0;
        assert!(
            claim_with(dir.path(), MediaKind::Image, "image/png", || {
                attempts += 1;
                taken
            })
            .is_err()
        );
        assert_eq!(attempts, 8);
        assert_eq!(std::fs::read(existing)?, b"existing");
        assert_eq!(dir.path().read_dir()?.count(), 2);
        Ok(())
    }

    #[test]
    fn only_verified_formats_choose_extensions() -> anyhow::Result<()> {
        for (kind, mime, extension) in [
            (MediaKind::Image, "image/jpeg", "jpg"),
            (MediaKind::Image, "image/png", "png"),
            (MediaKind::Image, "image/gif", "gif"),
            (MediaKind::Image, "image/webp", "webp"),
            (MediaKind::Video, "video/quicktime", "mov"),
            (MediaKind::Video, "video/mp4", "mp4"),
            (MediaKind::Video, "video/webm", "webm"),
            (MediaKind::Markdown, markdown::MIME, "md"),
        ] {
            assert_eq!(safe_extension(mime, kind)?, extension);
        }
        let dir = tempfile::tempdir()?;
        for (kind, mime) in [
            (MediaKind::Image, "image/../../marker"),
            (MediaKind::Image, "video/webm"),
            (MediaKind::Video, "video/mp4.exe"),
            (MediaKind::Markdown, "text/html"),
        ] {
            assert!(claim_with(dir.path(), kind, mime, Uuid::new_v4).is_err());
        }
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }
}
