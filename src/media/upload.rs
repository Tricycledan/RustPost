//! Upload for the media subsystem.

use super::*;

/// A file field that is hashed as it is read, so a rejected upload can still be
/// recognized when the same bytes are submitted again.
pub struct UploadField<'a> {
    field: Field<'a>,
    hasher: Sha256,
}

impl<'a> UploadField<'a> {
    #[must_use]
    pub fn new(field: Field<'a>) -> Self {
        Self {
            field,
            hasher: Sha256::new(),
        }
    }

    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.field.file_name()
    }

    async fn chunk(
        &mut self,
    ) -> Result<Option<axum::body::Bytes>, axum::extract::multipart::MultipartError> {
        let chunk = self.field.chunk().await?;
        if let Some(chunk) = &chunk {
            self.hasher.update(chunk);
        }
        Ok(chunk)
    }

    /// Read whatever a rejection left behind without storing it. `None` means
    /// the file did not arrive completely.
    pub async fn finish(mut self) -> Option<String> {
        while self.chunk().await.ok()?.is_some() {}
        Some(hex_lower(self.hasher.finalize().as_ref()))
    }
}

static UPLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

/// # Errors
/// Returns an error if upload validation, storage admission or publication fails.
pub async fn save_upload(
    pool: &SqlitePool,
    settings: &Settings,
    paths: &RuntimePaths,
    ffmpeg: &FfmpegStatus,
    owner_user_id: Option<i64>,
    field: &mut UploadField<'_>,
) -> anyhow::Result<i64> {
    Ok(
        save_upload_inner(pool, settings, paths, ffmpeg, owner_user_id, field, None)
            .await?
            .accept(),
    )
}

pub(super) async fn save_upload_inner(
    pool: &SqlitePool,
    settings: &Settings,
    paths: &RuntimePaths,
    ffmpeg: &FfmpegStatus,
    owner_user_id: Option<i64>,
    field: &mut UploadField<'_>,
    required_image_label: Option<&'static str>,
) -> anyhow::Result<PendingMedia> {
    let _temp_operation = crate::runtime::begin_temp_operation();
    let _permit = upload_permit().await?;
    let upload = stage_upload(pool, settings, paths, owner_user_id, field).await?;
    let context = UploadContext {
        pool,
        settings,
        paths,
        ffmpeg,
        background: required_image_label.is_none(),
    };
    save_staged_upload(&context, upload, required_image_label).await
}

async fn upload_permit() -> anyhow::Result<tokio::sync::SemaphorePermit<'static>> {
    Ok(
        tokio::time::timeout(std::time::Duration::from_secs(30), UPLOADS.acquire())
            .await
            .map_err(|_| Rejection::Busy("uploads are busy; try again shortly"))??,
    )
}

/// Keep bytes in bounded temporary storage until all multipart fields, including
/// a possible reply target after the file, have passed admission.
pub struct PostUpload {
    upload: StagedUpload,
    _operation: crate::runtime::TempOperationGuard,
}

impl PostUpload {
    pub async fn stage(
        pool: &SqlitePool,
        settings: &Settings,
        paths: &RuntimePaths,
        owner_user_id: Option<i64>,
        field: &mut UploadField<'_>,
    ) -> anyhow::Result<Self> {
        let operation = crate::runtime::begin_temp_operation();
        let _permit = upload_permit().await?;
        let upload = stage_upload(pool, settings, paths, owner_user_id, field).await?;
        Ok(Self {
            upload,
            _operation: operation,
        })
    }

    pub async fn save(
        self,
        pool: &SqlitePool,
        settings: &Settings,
        paths: &RuntimePaths,
        ffmpeg: &FfmpegStatus,
    ) -> anyhow::Result<i64> {
        let _permit = upload_permit().await?;
        let context = UploadContext {
            pool,
            settings,
            paths,
            ffmpeg,
            background: true,
        };
        Ok(save_staged_upload(&context, self.upload, None)
            .await?
            .accept())
    }
}

async fn stage_upload(
    pool: &SqlitePool,
    settings: &Settings,
    paths: &RuntimePaths,
    owner_user_id: Option<i64>,
    field: &mut UploadField<'_>,
) -> anyhow::Result<StagedUpload> {
    let original_filename = field.file_name().unwrap_or("upload").to_owned();
    reject_path_tricks(&original_filename)?;
    let id = Uuid::new_v4().simple().to_string();
    let staging_path = paths.staged_upload_path(&id);
    // Return the file and its guard together. Cancellation during create
    // must clean up only a path that the worker successfully reserved.
    let (file, mut staging) = tokio::task::spawn_blocking(move || {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging_path)?;
        Ok::<_, std::io::Error>((file, StagedUploadGuard::new(staging_path)))
    })
    .await??;
    let reservation =
        crate::storage_limits::Reservation::new(pool, settings, paths, owner_user_id).await?;
    let bytes = write_upload_to_staging(settings, &mut staging, field, file, &reservation).await?;
    Ok(StagedUpload {
        reservation,
        owner_user_id,
        original_filename,
        staging,
        bytes,
    })
}

pub(super) async fn save_staged_upload(
    context: &UploadContext<'_>,
    upload: StagedUpload,
    required_image_label: Option<&'static str>,
) -> anyhow::Result<PendingMedia> {
    save_staged_upload_inner(context, upload, required_image_label).await
}

pub(super) async fn save_staged_upload_inner(
    context: &UploadContext<'_>,
    upload: StagedUpload,
    required_image_label: Option<&'static str>,
) -> anyhow::Result<PendingMedia> {
    let mut prepared = prepare_staged_upload(context.settings, upload).await?;
    if let Some(label) = required_image_label
        && prepared.media_kind != MediaKind::Image
    {
        anyhow::bail!("{label} must be an image");
    }
    if let Some(media_id) = try_insert_duplicate(
        context,
        &prepared,
        MediaHashKind::Original,
        &prepared.original_sha256,
    )
    .await?
    {
        prepared.staging.remove().await;
        return Ok(media_id);
    }
    store_new_upload(context, prepared).await
}

pub(super) async fn prepare_staged_upload(
    settings: &Settings,
    upload: StagedUpload,
) -> anyhow::Result<PreparedUpload> {
    let (kind, original_sha256, prefix) = sniff_and_hash(upload.staging.path()).await?;
    let (mime, media_kind) = if markdown::is_markdown_name(&upload.original_filename) {
        markdown::validate(&upload.original_filename, upload.bytes, settings, kind)?;
        (markdown::MIME.to_owned(), MediaKind::Markdown)
    } else {
        let kind = kind.ok_or(convert::UNSUPPORTED)?;
        let mime = kind.mime_type();
        (mime.to_owned(), classify(settings, mime, upload.bytes)?)
    };
    if media_kind == MediaKind::Image
        && let Some((width, height)) = image_dimensions(&prefix)
    {
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        if pixels > MAX_IMAGE_PIXELS {
            anyhow::bail!(Rejection::Invalid(
                "image dimensions exceed the maximum supported size"
            ));
        }
    }
    Ok(PreparedUpload {
        reservation: upload.reservation,
        owner_user_id: upload.owner_user_id,
        original_filename: upload.original_filename,
        staging: upload.staging,
        bytes: upload.bytes,
        mime,
        media_kind,
        original_sha256,
    })
}

pub(super) async fn store_new_upload(
    context: &UploadContext<'_>,
    mut upload: PreparedUpload,
) -> anyhow::Result<PendingMedia> {
    let (original_path, _) = claim_media_path(
        context.paths,
        &context.paths.uploads_originals,
        upload.media_kind,
        &upload.mime,
    )?;
    let mut original_cleanup = StagedUploadGuard::new(original_path.clone());
    let original_public_path = public_upload_path(context.paths, &original_path)?;
    // Rename is a short metadata operation. Keep it synchronous so cancellation
    // cannot race a detached Tokio filesystem operation with guard cleanup.
    std::fs::rename(upload.staging.path(), &original_path)?;
    upload.staging.disarm();
    let stored = initial_variant(context, &upload, &original_path).await;
    let normalized_sha256 = match hash_file(&stored.path).await {
        Ok(hash) => hash,
        Err(error) => {
            cleanup_unreferenced_uploads(context.pool, [&original_path, &stored.path]).await;
            return Err(error);
        }
    };
    let keep_original = stored.state != "converted" || context.settings.media.keep_original_uploads;
    if !keep_original {
        original_cleanup.remove().await;
    }

    if let Some(media_id) = try_insert_duplicate(
        context,
        &upload,
        MediaHashKind::Normalized,
        &normalized_sha256,
    )
    .await?
    {
        cleanup_unreferenced_uploads(context.pool, [&original_path, &stored.path]).await;
        return Ok(media_id);
    }

    // Only transfer published paths to the database worker. If removing an
    // unwanted original failed, its local guard will retry on drop.
    let cleanup = if keep_original {
        vec![original_cleanup, stored.cleanup]
    } else {
        vec![stored.cleanup]
    };
    let record = NewMediaRecord {
        reservation_id: upload.reservation.id().to_owned(),
        cleanup,
        owner_user_id: upload.owner_user_id,
        original_filename: upload.original_filename.clone(),
        original_path: keep_original.then(|| original_path.to_string_lossy().into_owned()),
        original_public_path: keep_original.then_some(original_public_path),
        stored_path: stored.path.to_string_lossy().into_owned(),
        public_path: stored.public_path,
        mime_type: stored.mime_type,
        media_kind: upload.media_kind.as_str().to_owned(),
        byte_len: i64::try_from(upload.bytes)?,
        conversion_state: stored.state,
        ffmpeg_stderr: stored.stderr,
        original_sha256: upload.original_sha256.clone(),
        normalized_sha256: normalized_sha256.clone(),
    };
    let media_id = match insert_new_media_record(context.pool, context.paths, record).await {
        Ok(media_id) => media_id,
        Err(error) => {
            if let Some(media_id) =
                try_insert_duplicate_after_canonical_conflict(context, &upload, &normalized_sha256)
                    .await?
            {
                cleanup_unreferenced_uploads(context.pool, [&original_path, &stored.path]).await;
                return Ok(media_id);
            }
            cleanup_unreferenced_uploads(context.pool, [&original_path, &stored.path]).await;
            return Err(error);
        }
    };
    Ok(media_id)
}

pub(super) async fn insert_new_media_record(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    mut record: NewMediaRecord,
) -> anyhow::Result<PendingMedia> {
    let mut cleanup = PendingUploads::new(pool, paths);
    pool.call(move |conn| {
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO media (owner_user_id, original_filename, original_path, original_public_path, stored_path, public_path, mime_type, media_kind, byte_len, conversion_state, ffmpeg_stderr, original_sha256, normalized_sha256) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                record.owner_user_id,
                record.original_filename,
                record.original_path,
                record.original_public_path,
                record.stored_path,
                record.public_path,
                record.mime_type,
                record.media_kind,
                record.byte_len,
                record.conversion_state,
                record.ffmpeg_stderr,
                record.original_sha256,
                record.normalized_sha256,
            ],
        )?;
        let media_id = tx.last_insert_rowid();
        tx.execute("DELETE FROM storage_reservations WHERE id=?",[&record.reservation_id])?;
        record_media_job_in_tx(
            &tx,
            media_id,
            &record.conversion_state,
            &record.ffmpeg_stderr,
        )?;
        tx.commit()?;
        // The DB worker owns cleanup through commit, even if the HTTP future
        // is cancelled while waiting for this result.
        for guard in &mut record.cleanup { guard.disarm(); }
        cleanup.track(media_id);
        Ok(PendingMedia { id: media_id, cleanup })
    })
    .await
}

pub(super) fn record_media_job_in_tx(
    tx: &rusqlite::Transaction<'_>,
    media_id: i64,
    state: &str,
    stderr: &str,
) -> anyhow::Result<()> {
    if state == "queued" {
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM media_work WHERE status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            count < jobs::QUEUE_LIMIT,
            Rejection::Busy("media processing queue is full; try again later")
        );
        tx.execute(
            "INSERT INTO media_work(media_id,status) VALUES(?,'queued')",
            [media_id],
        )?;
        tx.execute(
            "INSERT INTO media_jobs(media_id,status) VALUES(?,'queued')",
            [media_id],
        )?;
        return Ok(());
    }
    if state != "converted" && state != "fallback" {
        return Ok(());
    }
    let stderr_summary = stderr_summary_for_db(stderr);
    tx.execute(
        "INSERT INTO media_jobs (media_id, status, stderr_summary, finished_at) VALUES (?, ?, ?, CURRENT_TIMESTAMP)",
        params![media_id, state, stderr_summary],
    )?;
    Ok(())
}

pub(super) async fn write_upload_to_staging(
    settings: &Settings,
    staging: &mut StagedUploadGuard,
    field: &mut UploadField<'_>,
    file: std::fs::File,
    reservation: &crate::storage_limits::Reservation,
) -> anyhow::Result<u64> {
    let result = tokio::time::timeout(
        std::time::Duration::from_hours(1),
        write_upload_to_staging_inner(settings, file, field, reservation),
    )
    .await
    .map_err(|_| Rejection::Invalid("upload timed out; try again"))?;
    if result.is_err() {
        staging.remove().await;
    }
    result
}

pub(super) async fn write_upload_to_staging_inner(
    settings: &Settings,
    file: std::fs::File,
    field: &mut UploadField<'_>,
    reservation: &crate::storage_limits::Reservation,
) -> anyhow::Result<u64> {
    let mut file = tokio::fs::File::from_std(file);
    let document = field.file_name().is_some_and(markdown::is_markdown_name);
    let limit = if document {
        markdown::upload_limit(settings)
    } else {
        settings
            .media
            .max_image_size
            .max(settings.media.max_video_size)
    };
    let mut bytes = 0_u64;
    while let Some(chunk) = tokio::time::timeout(std::time::Duration::from_secs(120), field.chunk())
        .await
        .map_err(|_| Rejection::Invalid("upload stalled; try again"))?
        .map_err(|error| upload_read_error(&error))?
    {
        let previous_bytes = bytes;
        bytes = bytes
            .checked_add(u64::try_from(chunk.len())?)
            .ok_or_else(|| Rejection::over_limit("This file", limit))?;
        anyhow::ensure!(bytes <= limit, Rejection::over_limit("This file", limit));
        if document && markdown::has_binary_controls(&chunk) {
            anyhow::bail!(Rejection::Invalid(markdown::NOT_TEXT));
        }
        reservation
            .grow(
                bytes,
                previous_bytes == 0
                    || bytes / (8 * 1024 * 1024) != previous_bytes / (8 * 1024 * 1024),
            )
            .await?;
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(bytes)
}

fn upload_read_error(error: &axum::extract::multipart::MultipartError) -> Rejection {
    if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
        Rejection::TooLarge(
            "This submission is larger than the site allows. Use fewer or smaller files."
                .to_owned(),
        )
    } else {
        Rejection::Invalid("the upload was interrupted; try again")
    }
}

pub(super) async fn remove_staged_upload(path: &Path) -> bool {
    match tokio::fs::remove_file(path).await {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            tracing::warn!(
                diagnostic = crate::console::operations::failure_reason(&error.into()),
                "temp file cleanup failed"
            );
            false
        }
    }
}

/// Removes upload scratch files that are not referenced by any `media` row.
///
/// The reference check protects a concurrently committed canonical row from
/// having its file removed by a duplicate-upload cleanup path.
pub(super) async fn cleanup_unreferenced_uploads<const N: usize>(
    pool: &SqlitePool,
    paths: [&Path; N],
) {
    let unique_paths = paths.into_iter().collect::<BTreeSet<_>>();
    for path in unique_paths {
        let path_string = path.to_string_lossy().into_owned();
        let referenced = pool
            .call(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT 1 FROM media WHERE original_path = ? OR stored_path = ? OR thumbnail_path = ? LIMIT 1",
                        params![path_string, path_string, path_string],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some())
            })
            .await;
        match referenced {
            Ok(false) => {}
            Ok(true) => continue,
            Err(error) => {
                tracing::warn!(
                    diagnostic = crate::console::operations::failure_reason(&error),
                    "media cleanup could not verify references"
                );
                continue;
            }
        }
        remove_staged_upload(path).await;
    }
}

async fn initial_variant(
    context: &UploadContext<'_>,
    upload: &PreparedUpload,
    original: &Path,
) -> StoredVariant {
    if context.background
        && jobs::conversion_requested(context.settings, context.ffmpeg, upload.media_kind)
    {
        convert::original_fallback(original, context.paths, &upload.mime, "queued", "")
    } else {
        convert_or_original(
            context.settings,
            context.paths,
            context.ffmpeg,
            original,
            upload.media_kind,
            &upload.mime,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_after_rename_removes_the_unpublished_original() -> anyhow::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let dir = tempfile::tempdir()?;
            let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
            paths.ensure()?;
            let pool = crate::db::connect(&paths.database_path).await?;
            crate::db::migrate(&pool).await?;
            let settings = Settings::default();
            let ffmpeg = FfmpegStatus {
                available: false,
                version: String::new(),
                supports_webp: false,
                supports_vp9: false,
                error: None,
            };
            let context = UploadContext {
                pool: &pool,
                settings: &settings,
                paths: &paths,
                ffmpeg: &ffmpeg,
                background: true,
            };
            let staging = paths.staged_upload_path("source");
            let bytes = b"\x89PNG\r\n\x1a\n";
            std::fs::write(&staging, bytes)?;
            let prepared = prepare_staged_upload(
                &settings,
                StagedUpload {
                    reservation: crate::storage_limits::Reservation::new(
                        &pool, &settings, &paths, None,
                    )
                    .await?,
                    owner_user_id: None,
                    original_filename: "cancel-marker.png".to_owned(),
                    staging: StagedUploadGuard::new(staging.clone()),
                    bytes: u64::try_from(bytes.len())?,
                },
            )
            .await?;

            // Hold the only filesystem worker. The first poll reserves and
            // renames synchronously, then stops at the hash read before SQL.
            let (release, wait) = tokio::sync::oneshot::channel::<()>();
            let (started, ready) = tokio::sync::oneshot::channel();
            let worker = tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = wait.blocking_recv();
            });
            ready.await?;
            let mut upload = Box::pin(store_new_upload(&context, prepared));
            tokio::select! {
                biased;
                result = &mut upload => {
                    result?;
                    anyhow::bail!("upload completed before the filesystem worker resumed");
                }
                () = std::future::ready(()) => {}
            }
            assert!(!staging.try_exists()?);
            let path = paths
                .uploads_originals
                .read_dir()?
                .next()
                .ok_or_else(|| anyhow::anyhow!("no claim"))??
                .path();
            assert_eq!(std::fs::read(&path)?, bytes);
            drop(upload);
            drop(release);
            worker.await?;
            assert!(!path.try_exists()?);
            assert_eq!(paths.uploads_originals.read_dir()?.count(), 0);
            pool.call(|conn| {
                assert_eq!(
                    conn.query_row("SELECT COUNT(*) FROM media", [], |r| r.get::<_, i64>(0))?,
                    0
                );
                Ok(())
            })
            .await
        })
    }
}
