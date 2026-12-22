//! Deduplicate for the media subsystem.

use super::*;

pub const REUSE_ATTEMPTS: usize = 3;

pub(super) async fn try_insert_duplicate(
    context: &UploadContext<'_>,
    upload: &PreparedUpload,
    hash_kind: MediaHashKind,
    hash: &str,
) -> anyhow::Result<Option<PendingMedia>> {
    for _ in 0..REUSE_ATTEMPTS {
        let Some(canonical) = find_duplicate_media(
            context.pool,
            context.paths,
            upload.media_kind,
            hash_kind,
            hash,
        )
        .await?
        else {
            return Ok(None);
        };
        #[cfg(test)]
        handoff::pause().await;
        let id = canonical.id;
        if let Some(alias) = insert_duplicate_media(context, upload, canonical).await? {
            tracing::info!(
                canonical_media_id = id,
                media_kind = upload.media_kind.as_str(),
                hash_kind = ?hash_kind,
                "reusing media by content hash"
            );
            return Ok(Some(alias));
        }
    }
    anyhow::bail!(Rejection::Busy(
        "media changed during upload; retry the upload"
    ))
}

pub(super) async fn try_insert_duplicate_after_canonical_conflict(
    context: &UploadContext<'_>,
    upload: &PreparedUpload,
    normalized_sha256: &str,
) -> anyhow::Result<Option<PendingMedia>> {
    if let Some(media_id) = try_insert_duplicate(
        context,
        upload,
        MediaHashKind::Original,
        &upload.original_sha256,
    )
    .await?
    {
        return Ok(Some(media_id));
    }
    try_insert_duplicate(
        context,
        upload,
        MediaHashKind::Normalized,
        normalized_sha256,
    )
    .await
}

#[derive(Clone, Copy)]
pub enum AliasMetadata<'a> {
    Upload,
    Import { alt_text: &'a str, is_nsfw: bool },
}

impl StoredMedia {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            stored_path: row.get(1)?,
            public_path: row.get(2)?,
            mime_type: row.get(3)?,
            media_kind: row.get(4)?,
            original_sha256: row.get(5)?,
            normalized_sha256: row.get(6)?,
            is_nsfw: row.get(7)?,
        })
    }

    // Validation reads and hashes the file outside SQLite. Under a write
    // transaction only the exact version inspected is safe to use or retire.
    fn still_current(&self, tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<bool> {
        let current = tx
            .query_row(
                "SELECT id, stored_path, public_path, mime_type, media_kind, original_sha256,
                    normalized_sha256, is_nsfw FROM media
             WHERE id = ? AND canonical_media_id IS NULL",
                [self.id],
                Self::from_row,
            )
            .optional()?;
        Ok(current.as_ref() == Some(self))
    }

    pub(crate) fn attach(
        &self,
        tx: &rusqlite::Transaction<'_>,
        owner: Option<i64>,
        filename: &str,
        bytes: i64,
        source_hash: &str,
        metadata: AliasMetadata<'_>,
    ) -> rusqlite::Result<Option<i64>> {
        if !self.still_current(tx)? {
            return Ok(None);
        }
        let (alt_text, is_nsfw, state) = match metadata {
            AliasMetadata::Upload => ("", self.is_nsfw, "duplicate"),
            AliasMetadata::Import { alt_text, is_nsfw } => (alt_text, is_nsfw, "imported"),
        };
        tx.execute(
            "INSERT INTO media (
                owner_user_id, original_filename, stored_path, public_path, mime_type,
                media_kind, byte_len, alt_text, is_nsfw, original_sha256,
                normalized_sha256, canonical_media_id, conversion_state
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,
                COALESCE((SELECT CASE status WHEN 'running' THEN 'processing'
                    WHEN 'queued' THEN 'queued' WHEN 'failed' THEN 'failed' END
                    FROM media_work WHERE media_id=?12),?13))",
            params![
                owner,
                filename,
                self.stored_path,
                self.public_path,
                self.mime_type,
                self.media_kind,
                bytes,
                alt_text,
                is_nsfw,
                source_hash,
                self.normalized_sha256,
                self.id,
                state,
            ],
        )?;
        Ok(Some(tx.last_insert_rowid()))
    }
}

async fn insert_duplicate_media(
    context: &UploadContext<'_>,
    upload: &PreparedUpload,
    canonical: StoredMedia,
) -> anyhow::Result<Option<PendingMedia>> {
    let owner = upload.owner_user_id;
    let filename = upload.original_filename.clone();
    let bytes = i64::try_from(upload.bytes)?;
    let source_hash = upload.original_sha256.clone();
    let reservation_id = upload.reservation.id().to_owned();
    let mut cleanup = PendingUploads::new(context.pool, context.paths);
    context
        .pool
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let Some(id) = canonical.attach(
                &tx,
                owner,
                &filename,
                bytes,
                &source_hash,
                AliasMetadata::Upload,
            )?
            else {
                return Ok(None);
            };
            tx.execute(
                "DELETE FROM storage_reservations WHERE id=?",
                [reservation_id],
            )?;
            tx.commit()?;
            cleanup.track(id);
            Ok(Some(PendingMedia { id, cleanup }))
        })
        .await
}

pub fn canonical_by_hash(
    conn: &rusqlite::Connection,
    media_kind: &str,
    hash_kind: MediaHashKind,
    hash: &str,
) -> rusqlite::Result<Option<StoredMedia>> {
    // Both nonempty hashes have unique partial indexes on canonical rows.
    let sql = match hash_kind {
        MediaHashKind::Original => {
            "SELECT id, stored_path, public_path, mime_type, media_kind,
            original_sha256, normalized_sha256, is_nsfw FROM media
            WHERE canonical_media_id IS NULL AND media_kind = ? AND original_sha256 = ?"
        }
        MediaHashKind::Normalized => {
            "SELECT id, stored_path, public_path, mime_type, media_kind,
            original_sha256, normalized_sha256, is_nsfw FROM media
            WHERE canonical_media_id IS NULL AND media_kind = ? AND normalized_sha256 = ?"
        }
    };
    conn.query_row(sql, params![media_kind, hash], StoredMedia::from_row)
        .optional()
}

pub async fn find_duplicate_media(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    media_kind: MediaKind,
    hash_kind: MediaHashKind,
    hash: &str,
) -> anyhow::Result<Option<StoredMedia>> {
    for _ in 0..REUSE_ATTEMPTS {
        let query = hash.to_owned();
        let Some(candidate) = pool
            .call(move |conn| {
                Ok(canonical_by_hash(
                    conn,
                    media_kind.as_str(),
                    hash_kind,
                    &query,
                )?)
            })
            .await?
        else {
            return Ok(None);
        };
        if validate_canonical_media(paths, &candidate, media_kind, hash_kind, hash).await {
            return Ok(Some(candidate));
        }
        #[cfg(test)]
        handoff::pause().await;
        let quarantined = pool
            .call(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                if !candidate.still_current(&tx)? {
                    return Ok(false);
                }
                tracing::warn!(
                    media_id = candidate.id,
                    ?hash_kind,
                    "ignoring invalid duplicate media candidate"
                );
                tx.execute(
                    "UPDATE media SET original_sha256 = '', normalized_sha256 = NULL WHERE id = ?",
                    [candidate.id],
                )?;
                tx.commit()?;
                Ok(true)
            })
            .await?;
        if quarantined {
            return Ok(None);
        }
    }
    anyhow::bail!("media changed during validation; retry the operation")
}

pub(super) async fn validate_canonical_media(
    paths: &RuntimePaths,
    candidate: &StoredMedia,
    expected_kind: MediaKind,
    hash_kind: MediaHashKind,
    expected_hash: &str,
) -> bool {
    if candidate.media_kind != expected_kind.as_str()
        || MediaKind::from_mime(&candidate.mime_type) != Some(expected_kind)
    {
        return false;
    }
    let path = PathBuf::from(&candidate.stored_path);
    if !safe_stored_media_path(paths, &path, expected_kind) {
        return false;
    }
    let Ok(public_path) = public_upload_path(paths, &path) else {
        return false;
    };
    if public_path != candidate.public_path {
        return false;
    }
    if !stored_file_is_safe(paths, &path, expected_kind, &candidate.mime_type).await {
        return false;
    }
    let hash_to_check = match hash_kind {
        MediaHashKind::Original => candidate
            .normalized_sha256
            .as_deref()
            .filter(|hash| !hash.is_empty())
            .or_else(|| {
                (!candidate.original_sha256.is_empty())
                    .then_some(candidate.original_sha256.as_str())
            }),
        MediaHashKind::Normalized => Some(expected_hash),
    };
    let Some(hash_to_check) = hash_to_check else {
        return false;
    };
    hash_file(&path)
        .await
        .is_ok_and(|actual_hash| actual_hash == hash_to_check)
}

pub(super) async fn stored_file_is_safe(
    paths: &RuntimePaths,
    path: &Path,
    media_kind: MediaKind,
    mime_type: &str,
) -> bool {
    if !path_extension_matches_mime(path, media_kind, mime_type) {
        return false;
    }
    let Ok(metadata) = tokio::fs::symlink_metadata(path).await else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    let Ok(canonical_path) = tokio::fs::canonicalize(path).await else {
        return false;
    };
    for root in storage::allowed_roots(paths, media_kind) {
        let Ok(canonical_root) = tokio::fs::canonicalize(root).await else {
            return false;
        };
        if canonical_path.starts_with(canonical_root) {
            return true;
        }
    }
    false
}

pub(super) fn path_extension_matches_mime(
    path: &Path,
    media_kind: MediaKind,
    mime_type: &str,
) -> bool {
    let Some(extension) = path.extension() else {
        return false;
    };
    extension.eq_ignore_ascii_case(media_kind.extension(mime_type))
        || (mime_type == "image/jpeg" && extension.eq_ignore_ascii_case("jpeg"))
}
