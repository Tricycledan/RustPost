//! Short, owner-only deletion recovery. Administrative removals never acquire a recovery marker.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteOutcome {
    Unchanged,
    Recoverable,
    Final,
}

/// Returns whether this request opened an undo window.
///
/// # Errors
/// Returns an error if the deletion and its recovery or cleanup records cannot be committed.
pub async fn delete(
    pool: &SqlitePool,
    actor: i64,
    post: i64,
    admin: bool,
    seconds: u64,
) -> anyhow::Result<bool> {
    Ok(delete_with_outcome(pool, actor, post, admin, seconds).await? == DeleteOutcome::Recoverable)
}

pub(crate) async fn delete_with_outcome(
    pool: &SqlitePool,
    actor: i64,
    post: i64,
    admin: bool,
    seconds: u64,
) -> anyhow::Result<DeleteOutcome> {
    let seconds = i64::try_from(seconds.min(300))?;
    let paths = crate::runtime::RuntimePaths::from_data_dir(pool.data_dir()?.to_owned());
    pool.call(move |conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let outcome = mark_deleted(&tx, actor, post, admin, seconds)?;
        let batch = if outcome == DeleteOutcome::Final {
            crate::media::detach_final_post(&tx, &paths, post)?
        } else {
            crate::media::cleanup::Batch::default()
        };
        tx.commit()?;
        batch.finish(conn, &paths);
        Ok(outcome)
    })
    .await
}

fn mark_deleted(
    tx: &rusqlite::Transaction<'_>,
    actor: i64,
    post: i64,
    admin: bool,
    seconds: i64,
) -> anyhow::Result<DeleteOutcome> {
    let row = tx
        .query_row(
            "SELECT user_id, is_deleted FROM posts WHERE id = ?",
            [post],
            |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?;
    let Some((owner, deleted)) = row else {
        return Ok(DeleteOutcome::Unchanged);
    };
    anyhow::ensure!(admin || owner == Some(actor), "cannot delete this post");
    if deleted {
        // Explicit moderation can finalize an owner's pending deletion.
        if admin
            && (owner != Some(actor) || seconds == 0)
            && tx.execute(
                "DELETE FROM recoverable_deletions WHERE post_id = ?",
                [post],
            )? > 0
        {
            return Ok(DeleteOutcome::Final);
        }
        return Ok(DeleteOutcome::Unchanged);
    }
    tx.execute(
        "UPDATE posts SET is_deleted = 1, deleted_at = CURRENT_TIMESTAMP WHERE id = ?",
        [post],
    )?;
    tx.execute(
        "UPDATE users SET pinned_post_id = NULL, updated_at = CURRENT_TIMESTAMP
             WHERE pinned_post_id = ?",
        [post],
    )?;
    tx.execute(
        "DELETE FROM recoverable_deletions WHERE post_id = ?",
        [post],
    )?;
    let outcome = if owner == Some(actor) && seconds > 0 {
        tx.execute(
            "INSERT INTO recoverable_deletions(post_id, user_id, expires_at)
                 VALUES(?, ?, unixepoch() + ?)",
            params![post, actor, seconds],
        )?;
        DeleteOutcome::Recoverable
    } else {
        DeleteOutcome::Final
    };
    Ok(outcome)
}

/// # Errors
/// Returns an error if the post is no longer recoverable by this user or restoration fails.
pub async fn restore(pool: &SqlitePool, user: i64, post: i64) -> anyhow::Result<()> {
    pool.call(move |conn| {
        let tx=conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed=tx.execute("UPDATE posts SET is_deleted=0,deleted_at=NULL WHERE id=? AND user_id=? AND EXISTS(SELECT 1 FROM recoverable_deletions WHERE post_id=? AND user_id=? AND expires_at>unixepoch()) AND EXISTS(SELECT 1 FROM users WHERE id=? AND is_deleted=0 AND is_suspended=0 AND deletion_requested_at IS NULL)",params![post,user,post,user,user])?;
        anyhow::ensure!(changed==1,"this deletion cannot be undone; the recovery window may have expired");
        tx.execute("DELETE FROM recoverable_deletions WHERE post_id=?",[post])?;
        tx.commit()?;Ok(())
    }).await
}

/// # Errors
/// Returns an error if expired posts cannot be queried. Individual media cleanup failures
/// are logged for retry.
pub async fn purge_due(
    pool: &SqlitePool,
    paths: &crate::runtime::RuntimePaths,
) -> anyhow::Result<()> {
    let ids=pool.call(|conn| {
        let mut statement=conn.prepare("SELECT post_id FROM recoverable_deletions WHERE expires_at<=unixepoch() ORDER BY expires_at LIMIT 32")?;
        Ok(statement.query_map([],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?)
    }).await?;
    for id in ids {
        if let Err(error) = crate::media::delete_post_media(pool, paths, id).await {
            tracing::warn!(post_id=id,error=%error,"expired deletion media cleanup will be retried");
        }
    }
    Ok(())
}
