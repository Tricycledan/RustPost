//! Delete for the media subsystem.

use super::*;

/// # Errors
/// Returns an error if the file is still referenced or the database cannot record cleanup.
pub async fn delete_media(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    media_id: i64,
) -> anyhow::Result<()> {
    let paths = paths.clone();
    pool.call(move |conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !referenced(&tx, media_id)?,
            "media is still referenced by a post or profile"
        );
        let batch = remove_unreferenced(&tx, &paths, [media_id])?;
        tx.commit()?;
        batch.finish(conn, &paths);
        Ok(())
    })
    .await
}

fn referenced(tx: &rusqlite::Transaction<'_>, media_id: i64) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM post_media WHERE media_id = ?1
            UNION ALL SELECT 1 FROM draft_media WHERE media_id = ?1
            UNION ALL SELECT 1 FROM users WHERE profile_picture_media_id = ?1 OR banner_media_id = ?1
        )",
        [media_id], |row| row.get(0),
    )
}

/// Call after detaching the subject's references, in the same transaction.
/// Promote surviving aliases before evaluating the final set of paths.
pub fn remove_unreferenced(
    tx: &rusqlite::Transaction<'_>,
    paths: &RuntimePaths,
    media_ids: impl IntoIterator<Item = i64>,
) -> anyhow::Result<cleanup::Batch> {
    let mut candidates = BTreeSet::new();
    for media_id in media_ids {
        if referenced(tx, media_id)? {
            continue;
        }
        let Some(variants) = tx
            .query_row(
                "SELECT original_path, stored_path, thumbnail_path FROM media WHERE id = ?",
                [media_id],
                |row| {
                    Ok([
                        row.get::<_, Option<String>>(0)?,
                        Some(row.get::<_, String>(1)?),
                        row.get(2)?,
                    ])
                },
            )
            .optional()?
        else {
            continue;
        };
        candidates.extend(
            variants
                .into_iter()
                .flatten()
                .filter(|path| !path.is_empty()),
        );
        promote_canonical_references(tx, media_id)?;
        tx.execute("DELETE FROM media_jobs WHERE media_id = ?", [media_id])?;
        tx.execute("DELETE FROM media WHERE id = ?", [media_id])?;
    }
    cleanup::enqueue(tx, paths, candidates)
}

pub(super) async fn validate_media_deletion_paths(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    media_id: i64,
) -> anyhow::Result<()> {
    let media_paths: Option<(Option<String>, String, Option<String>)> = pool
        .call(move |conn| {
            conn.query_row(
                "SELECT original_path, stored_path, thumbnail_path FROM media WHERE id = ?",
                [media_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(Into::into)
        })
        .await?;
    let Some((original_path, stored_path, thumbnail_path)) = media_paths else {
        return Ok(());
    };
    for path in [original_path, Some(stored_path), thumbnail_path]
        .into_iter()
        .flatten()
        .filter(|path| !path.is_empty())
    {
        validate_media_deletion_path(paths, Path::new(&path)).await?;
    }
    Ok(())
}

pub(super) async fn validate_media_deletion_path(
    paths: &RuntimePaths,
    path: &Path,
) -> anyhow::Result<()> {
    if !path.is_absolute() || has_parent_component(path) {
        anyhow::bail!("refusing to delete unsafe media path {}", path.display());
    }
    let allowed_roots = [
        &paths.uploads_originals,
        &paths.uploads_images,
        &paths.uploads_videos,
        &paths.uploads_thumbs,
    ];
    let Some(root) = allowed_roots
        .into_iter()
        .find(|root| path.starts_with(root))
    else {
        anyhow::bail!(
            "refusing to delete media path outside upload directories: {}",
            path.display()
        );
    };
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_file() {
        anyhow::bail!("refusing to delete non-file media path {}", path.display());
    }
    let canonical_root = tokio::fs::canonicalize(root).await?;
    let canonical_path = tokio::fs::canonicalize(path).await?;
    if !canonical_path.starts_with(canonical_root) {
        anyhow::bail!(
            "refusing to delete media path outside upload directories: {}",
            path.display()
        );
    }
    Ok(())
}

/// # Errors
/// Returns an error if the post attachments cannot be detached and their cleanup recorded.
pub async fn delete_post_media(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    post_id: i64,
) -> anyhow::Result<()> {
    let paths = paths.clone();
    pool.call(move |conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let batch = detach_final_post(&tx, &paths, post_id)?;
        tx.commit()?;
        batch.finish(conn, &paths);
        Ok(())
    })
    .await
}

/// Transfer responsibility from the undo marker to committed file records.
/// A stale purge must never consume a renewed deadline or a restored post.
pub fn detach_final_post(
    tx: &rusqlite::Transaction<'_>,
    paths: &RuntimePaths,
    post_id: i64,
) -> anyhow::Result<cleanup::Batch> {
    tx.execute(
        "DELETE FROM recoverable_deletions WHERE post_id=?1 AND expires_at<=unixepoch()
         AND EXISTS (SELECT 1 FROM posts WHERE id=?1 AND is_deleted=1)",
        [post_id],
    )?;
    let mut stmt = tx.prepare(
        "DELETE FROM post_media WHERE post_id=?1
         AND EXISTS (SELECT 1 FROM posts WHERE id=?1 AND is_deleted=1)
         AND NOT EXISTS (SELECT 1 FROM recoverable_deletions WHERE post_id=?1)
         RETURNING media_id",
    )?;
    let ids = stmt
        .query_map([post_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    remove_unreferenced(tx, paths, ids)
}

/// # Errors
/// Returns an error if attachment lookup fails or a media path is unsafe to delete.
pub async fn validate_post_media_deletion(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    post_id: i64,
) -> anyhow::Result<()> {
    for media_id in post_media_ids(pool, post_id).await? {
        validate_media_deletion_paths(pool, paths, media_id).await?;
    }
    Ok(())
}

pub(super) async fn post_media_ids(pool: &SqlitePool, post_id: i64) -> anyhow::Result<Vec<i64>> {
    pool.call(move |conn| {
        let mut stmt =
            conn.prepare("SELECT media_id FROM post_media WHERE post_id = ? ORDER BY position")?;
        let ids = stmt
            .query_map([post_id], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    })
    .await
}

fn promote_canonical_references(
    tx: &rusqlite::Transaction<'_>,
    media_id: i64,
) -> anyhow::Result<()> {
    let replacement: Option<i64> = tx
        .query_row(
            "SELECT id FROM media WHERE canonical_media_id = ? ORDER BY id ASC LIMIT 1",
            [media_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(replacement) = replacement else {
        return Ok(());
    };
    tx.execute(
        "UPDATE media SET original_sha256 = '', normalized_sha256 = NULL WHERE id = ?",
        [media_id],
    )?;
    tx.execute(
        "UPDATE media SET canonical_media_id = NULL WHERE id = ?",
        [replacement],
    )?;
    tx.execute(
        "UPDATE media SET canonical_media_id = ? WHERE canonical_media_id = ?",
        params![replacement, media_id],
    )?;
    tx.execute("UPDATE media_work SET media_id=?,status=CASE WHEN status='running' THEN CASE WHEN attempts<9 THEN 'queued' ELSE 'failed' END ELSE status END,lease_token='' WHERE media_id=?",params![replacement,media_id])?;
    tx.execute(
        "UPDATE media_jobs SET media_id=? WHERE media_id=?",
        params![replacement, media_id],
    )?;
    tx.execute("UPDATE media SET conversion_state=(SELECT CASE WHEN status='queued' THEN 'queued' WHEN status='failed' THEN 'failed' ELSE conversion_state END FROM media_work WHERE media_id=?) WHERE id=? AND EXISTS(SELECT 1 FROM media_work WHERE media_id=?)",params![replacement,replacement,replacement])?;
    Ok(())
}
