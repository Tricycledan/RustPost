use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

use anyhow::Context as _;
use rusqlite::{OptionalExtension as _, params};

use crate::auth;
use crate::config::Settings;
use crate::db::SqlitePool;
use crate::media::cleanup::{self, Batch, ManagedFiles, file_metadata};
use crate::runtime::RuntimePaths;

/// File-name prefix for durable pending-media-deletion journals.
///
/// The runtime temp cleanup never matches this prefix, so a pending journal is
/// never removed behind the account deletion path's back.
const PENDING_MEDIA_DELETION_PREFIX: &str = "pending-media-deletion-";
/// File-name suffix for durable pending-media-deletion journals.
const PENDING_MEDIA_DELETION_SUFFIX: &str = ".journal";
/// Maximum pending-media-deletion journals recovered in one pass.
const MAX_PENDING_MEDIA_DELETION_JOURNALS_PER_PASS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteAccountError {
    WrongPassword,
    UnsafeMediaPath(String),
    Database(String),
}

impl std::fmt::Display for DeleteAccountError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongPassword => formatter.write_str("password is incorrect"),
            Self::UnsafeMediaPath(path) => {
                write!(formatter, "refusing to delete unsafe media path: {path}")
            }
            Self::Database(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for DeleteAccountError {}

impl From<rusqlite::Error> for DeleteAccountError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<anyhow::Error> for DeleteAccountError {
    fn from(error: anyhow::Error) -> Self {
        Self::Database(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountDeletionSummary {
    pub deleted_media_files: usize,
}

/// # Errors
/// Returns an error for a wrong password or failure to scrub the account and record media cleanup.
pub async fn delete_account(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    user_id: i64,
    password: &str,
) -> Result<AccountDeletionSummary, DeleteAccountError> {
    let password_ok = auth::verify_user_password(pool, user_id, password)
        .await
        .map_err(|err| DeleteAccountError::Database(err.to_string()))?;
    if !password_ok {
        return Err(DeleteAccountError::WrongPassword);
    }

    let deleted_media_files = scrub_account_rows(pool, user_id, paths).await?;
    Ok(AccountDeletionSummary {
        deleted_media_files,
    })
}

/// A pending account deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletionRequest {
    /// When the deletion was requested.
    pub requested_at: String,
    /// When the account becomes eligible for permanent removal.
    pub scheduled_at: String,
}

/// Records a deletion request and the final deadline.
///
/// The account keeps authenticating while the deadline is in the future and
/// [`cancel_deletion`] clears the request. A configured grace period of zero
/// schedules the deadline immediately.
///
/// # Errors
/// Returns an error if the account is missing or the deletion request cannot be committed.
pub async fn request_deletion(
    pool: &SqlitePool,
    settings: &Settings,
    user_id: i64,
) -> anyhow::Result<DeletionRequest> {
    let grace_days = settings.accounts.deletion_grace_period_days;
    let modifier = format!("+{grace_days} days");
    pool.call(move |conn| {
        let tx = conn.transaction()?;
        let existing = tx
            .query_row(
                "SELECT deletion_requested_at, deletion_scheduled_at FROM users WHERE id = ? AND is_deleted = 0",
                [user_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        let Some((requested_at, scheduled_at)) = existing else {
            anyhow::bail!("account not found");
        };
        if let (Some(requested_at), Some(scheduled_at)) = (requested_at, scheduled_at) {
            tx.commit()?;
            return Ok(DeletionRequest {
                requested_at,
                scheduled_at,
            });
        }
        tx.execute(
            "UPDATE users SET deletion_requested_at = datetime('now'), deletion_scheduled_at = datetime('now', ?1), updated_at = CURRENT_TIMESTAMP WHERE id = ?",
            params![modifier, user_id],
        )?;
        let (requested_at, scheduled_at) = tx.query_row(
            "SELECT deletion_requested_at, deletion_scheduled_at FROM users WHERE id = ?",
            [user_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        tx.commit()?;
        Ok(DeletionRequest {
            requested_at,
            scheduled_at,
        })
    })
    .await
}

/// Clears a pending deletion request. Returns `true` when a request existed.
///
/// Cancellation is a no-op for accounts that are already permanently removed or
/// marked deleted, so it can never resurrect a deleted account.
///
/// # Errors
/// Returns an error if updating the pending deletion in the database fails.
pub async fn cancel_deletion(pool: &SqlitePool, user_id: i64) -> anyhow::Result<bool> {
    pool.call(move |conn| {
        let changed = conn.execute(
            "UPDATE users SET deletion_requested_at = NULL, deletion_scheduled_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_deleted = 0 AND deletion_requested_at IS NOT NULL",
            [user_id],
        )?;
        Ok(changed > 0)
    })
    .await
}

/// Reads the pending deletion window for an account, if any.
///
/// # Errors
/// Returns an error if the deletion deadline cannot be read.
pub async fn deletion_status(
    pool: &SqlitePool,
    user_id: i64,
) -> anyhow::Result<Option<DeletionRequest>> {
    pool.call(move |conn| {
        conn.query_row(
            "SELECT deletion_requested_at, deletion_scheduled_at FROM users WHERE id = ? AND is_deleted = 0 AND deletion_requested_at IS NOT NULL AND deletion_scheduled_at IS NOT NULL",
            [user_id],
            |row| {
                Ok(DeletionRequest {
                    requested_at: row.get(0)?,
                    scheduled_at: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
}

/// Permanently removes every account whose deletion deadline has passed.
///
/// Runs the same scrubbing logic as [`delete_account`] without a password
/// check, is safe to call repeatedly, and is driven by persisted timestamps so
/// it works after restarts. Failures for one account are logged and retried on
/// the next call; the returned count is the number of accounts fully removed.
///
/// # Errors
/// Returns an error if the database cannot list due deletions. Individual failures are
/// logged for retry and excluded from the returned count.
pub async fn finalize_due_deletions(
    pool: &SqlitePool,
    paths: &RuntimePaths,
) -> anyhow::Result<usize> {
    let due_ids = pool
        .call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id FROM users WHERE is_deleted = 0 AND deletion_scheduled_at IS NOT NULL AND datetime(deletion_scheduled_at) <= CURRENT_TIMESTAMP ORDER BY id",
            )?;
            let ids = stmt
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ids)
        })
        .await?;
    let mut removed = 0;
    for user_id in due_ids {
        match finalize_due_deletion(pool, paths, user_id).await {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    user_id,
                    error = %error,
                    "failed to finalize due account deletion; will retry on the next pass"
                );
            }
        }
    }
    Ok(removed)
}

/// Finalizes one due deletion, re-checking the persisted deadline and request
/// marker inside the scrubbing transaction so a concurrent cancellation wins.
///
/// Returns `true` when the account was removed in this call. Two concurrent
/// callers can never both claim the same account: the claim and the row
/// deletion share one transaction, and the loser observes no due row.
async fn finalize_due_deletion(
    pool: &SqlitePool,
    paths: &RuntimePaths,
    user_id: i64,
) -> anyhow::Result<bool> {
    let paths = paths.clone();
    let result = pool
        .call(move |conn| {
            let result: Result<Option<usize>, DeleteAccountError> = (|| {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let due = tx
                    .query_row(
                        "SELECT 1 FROM users WHERE id = ? AND is_deleted = 0 AND deletion_requested_at IS NOT NULL AND deletion_scheduled_at IS NOT NULL AND datetime(deletion_scheduled_at) <= CURRENT_TIMESTAMP",
                        [user_id],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                if !due {
                    tx.commit()?;
                    return Ok(None);
                }
                let batch = scrub_account_rows_in_tx(&tx, user_id, &paths)?;
                tx.commit()?;
                Ok(Some(batch.finish(conn, &paths)))
            })();
            Ok(result)
        })
        .await?;
    let result = result?;
    let Some(deleted_media_files) = result else {
        return Ok(false);
    };
    tracing::info!(
        user_id,
        deleted_media_files,
        "finalized scheduled account deletion"
    );
    Ok(true)
}

/// Collects every normalized handle the account ever held so release
/// tombstones can be recorded in the deletion transaction.
///
/// The current handle and the full username history are both included; the
/// caller records them before deleting the rows that store them.
fn account_normalized_usernames_in_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: i64,
) -> anyhow::Result<Vec<String>> {
    let mut usernames = BTreeSet::new();
    let current: Option<String> = tx
        .query_row(
            "SELECT normalized_username FROM users WHERE id = ?",
            [user_id],
            |row| row.get(0),
        )
        .optional()?;
    usernames.extend(current);
    let mut stmt =
        tx.prepare("SELECT normalized_username FROM username_history WHERE user_id = ?")?;
    let history = stmt
        .query_map([user_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    usernames.extend(history);
    Ok(usernames.into_iter().collect())
}

fn account_media_in_tx(tx: &rusqlite::Transaction<'_>, user_id: i64) -> anyhow::Result<Vec<i64>> {
    let mut stmt = tx.prepare(
        r"
            SELECT m.id
            FROM media m
            WHERE m.owner_user_id = ?
               OR m.id IN (
                    SELECT pm.media_id
                    FROM post_media pm
                    JOIN posts p ON p.id = pm.post_id
                    WHERE p.user_id = ?
               )
            ",
    )?;
    let rows = stmt
        .query_map(params![user_id, user_id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

async fn scrub_account_rows(
    pool: &SqlitePool,
    user_id: i64,
    paths: &RuntimePaths,
) -> Result<usize, DeleteAccountError> {
    let paths = paths.clone();
    pool.call(move |conn| {
        let result: Result<usize, DeleteAccountError> = (|| {
            let tx = conn.transaction()?;
            let batch = scrub_account_rows_in_tx(&tx, user_id, &paths)?;
            tx.commit()?;
            Ok(batch.finish(conn, &paths))
        })();
        Ok(result)
    })
    .await
    .map_err(|err| DeleteAccountError::Database(err.to_string()))?
}

/// Scrubs every row owned by one account inside an existing transaction.
///
/// Shared by the password-confirmed immediate deletion path and the scheduled
/// finalization path. The caller commits; any error rolls the transaction back.
/// Cleanup intent commits atomically with removal of the last reference.
///
/// Documented policy: permanent deletion releases the account's username
/// reservations. Release tombstones are recorded in `instance_settings` before
/// the `username_history` rows are deleted in this transaction, so old profile
/// URLs keep explaining that the handle belonged to a deleted account while
/// every handle becomes available again.
fn scrub_account_rows_in_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: i64,
    paths: &RuntimePaths,
) -> Result<Batch, DeleteAccountError> {
    tx.execute(
                "UPDATE users SET is_deleted = 1, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_deleted = 0",
                [user_id],
            )?;
    let media_ids = account_media_in_tx(tx, user_id)?;
    tx.execute("DELETE FROM sessions WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM recovery_phrases WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM muted_words WHERE user_id = ?", [user_id])?;
    tx.execute(
        "DELETE FROM rate_limit_events WHERE actor = ?",
        [format!("user:{user_id}")],
    )?;
    tx.execute(
        "DELETE FROM blocks WHERE blocker_id = ? OR blocked_id = ?",
        params![user_id, user_id],
    )?;
    tx.execute(
        "DELETE FROM mutes WHERE muter_id = ? OR muted_id = ?",
        params![user_id, user_id],
    )?;
    tx.execute(
        "DELETE FROM follows WHERE follower_id = ? OR followed_id = ?",
        params![user_id, user_id],
    )?;
    tx.execute(
        "DELETE FROM follow_requests WHERE requester_id = ? OR target_id = ?",
        params![user_id, user_id],
    )?;
    let released_usernames = account_normalized_usernames_in_tx(tx, user_id)?;
    tx.execute("DELETE FROM username_history WHERE user_id = ?", [user_id])?;
    crate::instance::record_released_usernames_tx(tx, &released_usernames)?;
    tx.execute("DELETE FROM account_imports WHERE user_id = ?", [user_id])?;
    tx.execute(
                "DELETE FROM notifications WHERE user_id = ? OR actor_user_id = ? OR post_id IN (SELECT id FROM posts WHERE user_id = ?)",
                params![user_id, user_id, user_id],
            )?;
    tx.execute(
                "DELETE FROM reports WHERE reporter_user_id = ? OR post_id IN (SELECT id FROM posts WHERE user_id = ?)",
                params![user_id, user_id],
            )?;
    tx.execute(
                "DELETE FROM likes WHERE user_id = ? OR post_id IN (SELECT id FROM posts WHERE user_id = ?)",
                params![user_id, user_id],
            )?;
    tx.execute(
                "DELETE FROM bookmarks WHERE user_id = ? OR post_id IN (SELECT id FROM posts WHERE user_id = ?)",
                params![user_id, user_id],
            )?;
    tx.execute(
                "DELETE FROM reposts WHERE user_id = ? OR post_id IN (SELECT id FROM posts WHERE user_id = ?)",
                params![user_id, user_id],
            )?;
    tx.execute("DELETE FROM drafts WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM poll_votes WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM posts WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM users WHERE id = ?", [user_id])?;
    Ok(crate::media::remove_unreferenced(tx, paths, media_ids)?)
}

/// Recover interrupted deletions using the active database, under the
/// same snapshot lease as other database work.
///
/// # Errors
/// Returns an error if the recovery worker cannot inspect the database or process pending
/// cleanup.
pub async fn recover_pending_media_deletions(
    pool: &SqlitePool,
    paths: &RuntimePaths,
) -> anyhow::Result<usize> {
    let paths = paths.clone();
    pool.call(move |conn| recover_pending_media_deletions_blocking(conn, &paths))
        .await
}

fn recover_pending_media_deletions_blocking(
    conn: &mut rusqlite::Connection,
    paths: &RuntimePaths,
) -> anyhow::Result<usize> {
    let mut scans = VecDeque::new();
    let mut read_error = None;
    for dir in [&paths.media_deletion_state_dir(), &paths.tmp_dir] {
        let entries = dir.canonicalize().and_then(|resolved| {
            if resolved
                != paths.data_dir.canonicalize()?.join(
                    dir.strip_prefix(&paths.data_dir)
                        .map_err(std::io::Error::other)?,
                )
            {
                return Err(std::io::Error::other("redirected journal directory"));
            }
            fs::read_dir(dir)
        });
        match entries {
            Ok(entries) => scans.push_back(entries),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                let error = anyhow::Error::from(error).context(format!(
                    "failed to read media deletion journal directory {}",
                    dir.display()
                ));
                tracing::warn!(%error);
                read_error = Some(error);
            }
        }
    }

    let mut attempted = 0usize;
    let mut recovered = cleanup::recover(conn, paths)?;
    // Alternate locations so a backlog in either directory cannot crowd out
    // the other. Keep the existing cap shared across both locations.
    while let Some(mut entries) = scans.pop_front() {
        let Some(entry) = entries.next() else {
            continue;
        };
        scans.push_back(entries);
        if attempted >= MAX_PENDING_MEDIA_DELETION_JOURNALS_PER_PASS {
            tracing::warn!(
                limit = MAX_PENDING_MEDIA_DELETION_JOURNALS_PER_PASS,
                "pending media deletion recovery stopped early; too many journals to process"
            );
            break;
        }
        let journal_path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => {
                tracing::warn!(error = %error, "failed to read media deletion journal directory entry");
                continue;
            }
        };
        if !is_pending_media_deletion_journal(&journal_path) {
            continue;
        }
        attempted += 1;
        match recover_pending_media_deletion_journal(conn, paths, &journal_path) {
            Ok(true) => recovered += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    journal = %journal_path.display(),
                    error = %error,
                    "failed to recover pending media deletion journal; keeping it for review"
                );
            }
        }
    }
    read_error.map_or(Ok(recovered), Err)
}

fn is_pending_media_deletion_journal(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name.starts_with(PENDING_MEDIA_DELETION_PREFIX) && name.ends_with(PENDING_MEDIA_DELETION_SUFFIX)
}

/// Legacy records have no commit marker. A surviving owner makes the
/// entire record ambiguous, even if some paths are no longer referenced.
fn recover_pending_media_deletion_journal(
    conn: &mut rusqlite::Connection,
    paths: &RuntimePaths,
    journal_path: &Path,
) -> anyhow::Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let files = ManagedFiles::new(&tx, paths)?;
    let metadata = fs::symlink_metadata(journal_path)?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= 8 * 1024 * 1024,
        "invalid or oversized media deletion journal"
    );
    let contents = fs::read_to_string(journal_path)?;
    anyhow::ensure!(
        contents.ends_with('\n'),
        "incomplete media deletion journal"
    );
    let mut lines = contents.lines();
    let user_id = lines.next().context("missing owner")?.parse::<i64>()?;
    let name = journal_path
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid journal name")?;
    anyhow::ensure!(
        user_id > 0 && name.starts_with(&format!("{PENDING_MEDIA_DELETION_PREFIX}{user_id}-")),
        "invalid media deletion journal owner"
    );
    let ambiguous: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)
             OR EXISTS(SELECT 1 FROM instance_settings WHERE key='media_cleanup_restored')",
        [user_id],
        |row| row.get(0),
    )?;
    if ambiguous {
        return Ok(false);
    }
    // Validate the whole record before removing anything.
    let mut candidates = BTreeMap::new();
    for raw in lines {
        let path = files.resolve(raw)?;
        if let Some(file) = file_metadata(&path)? {
            anyhow::ensure!(
                file.modified()? <= metadata.modified()?,
                "media file is newer than its legacy journal"
            );
            candidates.insert(path, cleanup::fingerprint(&file)?);
        }
    }
    let live = files.live_keys(&tx, candidates.keys().map(std::path::PathBuf::as_path))?;
    let mut complete = true;
    for (path, expected) in candidates {
        if live.contains(&files.key(&path)?) {
            complete = false;
            continue;
        }
        if let Err(error) = cleanup::unlink_matching(&path, &expected, |file| fs::remove_file(file))
        {
            complete = false;
            tracing::warn!(user_id, path = %path.display(), %error, "could not remove journaled file");
        }
    }
    if complete {
        fs::remove_file(journal_path)?;
    }
    tx.commit()?;
    Ok(complete)
}

#[cfg(test)]
mod interruption_tests;
