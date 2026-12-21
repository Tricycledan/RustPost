//! Media for the portability subsystem.

use super::*;
use crate::media::{MediaKind, claim_media_path, public_upload_path};

/// Rejects deleted and deletion-pending destination accounts.
pub(super) async fn ensure_import_destination(
    pool: &SqlitePool,
    user_id: i64,
) -> anyhow::Result<()> {
    let state = pool
        .call(move |conn| {
            conn.query_row(
                "SELECT is_deleted, deletion_requested_at, deletion_scheduled_at FROM users WHERE id = ?",
                [user_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(Into::into)
        })
        .await?;
    match state {
        None => anyhow::bail!("import destination account does not exist"),
        Some((is_deleted, _, _)) if is_deleted != 0 => {
            anyhow::bail!("import destination account is deleted")
        }
        Some((_, requested_at, scheduled_at))
            if requested_at.is_some() || scheduled_at.is_some() =>
        {
            anyhow::bail!("import destination account is pending deletion")
        }
        Some(_) => Ok(()),
    }
}

pub(super) async fn archive_already_imported(
    pool: &SqlitePool,
    user_id: i64,
    archive_id: &str,
) -> anyhow::Result<bool> {
    let archive_id = archive_id.to_owned();
    let existing = pool
        .call(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT 1 FROM account_imports WHERE user_id = ? AND archive_id = ?",
                    params![user_id, archive_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
        .await?;
    Ok(existing)
}

/// Copies every non-duplicate media entry into the destination upload
/// directories before the database transaction runs. On failure all files
/// copied so far are removed.
pub(super) async fn install_media_files(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    settings: &Settings,
    media: &[ValidatedMedia],
) -> anyhow::Result<InstalledMedia> {
    let mut decisions = Vec::with_capacity(media.len());
    let mut cleanup = Vec::new();
    for entry in media {
        match install_one_media(pool, paths, settings, entry).await {
            Ok((decision, copied_path)) => {
                if let Some(copied_path) = copied_path {
                    cleanup.push(copied_path);
                }
                decisions.push(decision);
            }
            Err(error) => {
                return Err(error);
            }
        }
    }
    Ok(InstalledMedia { decisions, cleanup })
}

pub(super) async fn install_one_media(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    settings: &Settings,
    entry: &ValidatedMedia,
) -> anyhow::Result<(MediaInstallDecision, Option<TempOutputGuard>)> {
    if let Some(canonical) = find_canonical_media(pool, &entry.media_kind, &entry.sha256).await? {
        return Ok((
            MediaInstallDecision::Canonical {
                canonical_id: canonical.id,
                stored_path: canonical.stored_path,
                public_path: canonical.public_path,
            },
            None,
        ));
    }
    let (directory, kind) =
        media_install_dir(paths, settings, &entry.media_kind, &entry.mime_type)?;
    let (target, file) = claim_media_path(paths, directory, kind, &entry.mime_type)?;
    let source = entry.staged_path.clone();
    let bytes = entry.byte_len;
    let archive_path = entry.archive_path.clone();
    let guard = TempOutputGuard::new(target);
    let cleanup = tokio::task::spawn_blocking(move || -> anyhow::Result<TempOutputGuard> {
        let _operation = crate::runtime::begin_temp_operation();
        copy_media_bytes(&source, file, bytes)
            .with_context(|| format!("failed to install imported media {archive_path}"))?;
        Ok(guard)
    })
    .await
    .context("media copy worker failed")??;
    let target = &cleanup.path;
    let public_path = public_upload_path(paths, target)?;
    Ok((
        MediaInstallDecision::Copied {
            stored_path: target.clone(),
            public_path,
        },
        Some(cleanup),
    ))
}

pub(super) async fn find_canonical_media(
    pool: &SqlitePool,
    media_kind: &str,
    sha256: &str,
) -> anyhow::Result<Option<CanonicalMedia>> {
    let media_kind = media_kind.to_owned();
    let sha256 = sha256.to_owned();
    pool.call(move |conn| {
        conn.query_row(
            r"
            SELECT id, stored_path, public_path FROM media
            WHERE canonical_media_id IS NULL AND media_kind = ? AND original_sha256 = ?
            ORDER BY id ASC LIMIT 1
            ",
            params![media_kind, sha256],
            |row| {
                Ok(CanonicalMedia {
                    id: row.get(0)?,
                    stored_path: row.get(1)?,
                    public_path: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
}

/// Chooses the upload directory for imported bytes. Types outside the
/// instance's convertible allow-list are stored in `originals` because the
/// server layer would never convert or serve them from images/videos.
pub(super) fn media_install_dir<'a>(
    paths: &'a RuntimePaths,
    settings: &Settings,
    media_kind: &str,
    mime_type: &str,
) -> anyhow::Result<(&'a Path, MediaKind)> {
    let (kind, allowed, directory) = match media_kind {
        "markdown" if mime_type == crate::media::markdown::MIME => {
            return Ok((&paths.uploads_originals, MediaKind::Markdown));
        }
        "image" => (
            MediaKind::Image,
            &settings.media.allowed_image_mime_types,
            &paths.uploads_images,
        ),
        "video" => (
            MediaKind::Video,
            &settings.media.allowed_video_mime_types,
            &paths.uploads_videos,
        ),
        _ => anyhow::bail!("media entry has an unsupported media kind"),
    };
    if allowed.iter().any(|allowed| allowed == mime_type) {
        Ok((directory, kind))
    } else {
        Ok((&paths.uploads_originals, kind))
    }
}

fn copy_media_bytes(source: &Path, mut target: File, expected: u64) -> anyhow::Result<()> {
    let mut source_file = File::open(source)
        .with_context(|| format!("failed to open staged media file {}", source.display()))?;
    let copied = io::copy(&mut source_file, &mut target)?;
    target
        .sync_all()
        .context("failed to flush imported media")?;
    if copied != expected {
        anyhow::bail!("copied media size does not match the archive entry");
    }
    Ok(())
}

pub(super) fn remove_files_best_effort(paths: &[PathBuf]) {
    for path in paths {
        if let Err(error) = fs::remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "failed to remove imported media file during cleanup"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_import_releases_only_the_unpublished_claim() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(directory.path().join("instance"));
        paths.ensure()?;
        let pool = crate::db::connect(&paths.database_path).await?;
        crate::db::migrate(&pool).await?;
        let existing = paths.uploads_images.join("existing.png");
        fs::write(&existing, b"existing")?;
        let current = existing.to_string_lossy().into_owned();
        pool.call(move |conn| {
            conn.execute(
                "INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len,original_sha256)
                 VALUES('prior.png',?1,'/uploads/images/existing.png','image/png','image',8,?2)",
                params![current, hex_lower(&Sha256::digest(b"existing"))],
            )?;
            Ok(())
        }).await?;
        let staged = paths.tmp_dir.join("import");
        fs::write(&staged, b"new")?;
        let entry = |id, bytes: &[u8]| -> anyhow::Result<ValidatedMedia> {
            Ok(ValidatedMedia {
                id,
                original_filename: "private-marker.png".to_owned(),
                mime_type: "image/png".to_owned(),
                media_kind: "image".to_owned(),
                byte_len: u64::try_from(bytes.len())?,
                alt_text: String::new(),
                is_nsfw: false,
                sha256: hex_lower(&Sha256::digest(bytes)),
                archive_path: format!("media/{id}.png"),
                staged_path: staged.clone(),
            })
        };
        let entries = [entry(1, b"existing")?, entry(2, b"new")?];
        // Stop between file installation and transferring the guards to the DB worker.
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let installed =
                install_media_files(&pool, &paths, &Settings::default(), &entries).await?;
            anyhow::ensure!(installed.cleanup.len() == 1, "unexpected claim count");
            let claimed = installed.cleanup[0].path.clone();
            sender
                .send(claimed)
                .map_err(|_| anyhow::anyhow!("cancelled before installation"))?;
            std::future::pending::<()>().await;
            drop(installed);
            Ok::<_, anyhow::Error>(())
        });
        let claimed = receiver.await?;
        assert_eq!(fs::read(&claimed)?, b"new");
        assert_eq!(fs::read(&existing)?, b"existing");
        task.abort();
        let Err(cancelled) = task.await else {
            anyhow::bail!("interrupted import unexpectedly finished");
        };
        assert!(cancelled.is_cancelled());
        assert!(!claimed.try_exists()?);
        assert_eq!(fs::read(existing)?, b"existing");
        assert_eq!(fs::read(staged)?, b"new");
        Ok(())
    }
}
