//! Read live queue state and historical media jobs in the same snapshot.

use rusqlite::Connection;

use super::{MediaJobFailure, MediaJobsReport, SqlitePool};

pub struct StorageReport {
    pub used_bytes: u64,
    pub reserved: u64,
    pub owners: Vec<(String, i64)>,
    pub conversions: ConversionReport,
}

pub async fn storage_report(pool: &SqlitePool) -> anyhow::Result<StorageReport> {
    pool.call(|conn| {
        let tx = conn.transaction()?;
        let used_bytes: i64 =
            tx.query_row("SELECT COALESCE(SUM(byte_len), 0) FROM media", [], |row| {
                row.get(0)
            })?;
        let reserved: i64 = tx.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM storage_reservations",
            [],
            |row| row.get(0),
        )?;
        let owners = tx
            .prepare(
                "SELECT COALESCE(u.username, 'Anonymous'), SUM(m.byte_len)
                 FROM media m LEFT JOIN users u ON u.id = m.owner_user_id
                 GROUP BY m.owner_user_id ORDER BY SUM(m.byte_len) DESC LIMIT 50",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let conversions = conversion_counts(&tx)?;
        tx.commit()?;
        Ok(StorageReport {
            used_bytes: u64::try_from(used_bytes)?,
            reserved: u64::try_from(reserved)?,
            owners,
            conversions,
        })
    })
    .await
}

// Keep the public report shape stable for library callers.
#[derive(Debug)]
pub struct ConversionReport {
    pub jobs: MediaJobsReport,
    pub deferred: i64,
    pub converted: i64,
    pub original: i64,
    pub retryable: i64,
    pub exhausted: i64,
    pub unknown: i64,
}

pub fn conversion_counts(conn: &Connection) -> rusqlite::Result<ConversionReport> {
    conn.query_row(
        concat!(
            include_str!("media_status.sql"),
            r"
            SELECT COUNT(*),
                   COUNT(*) FILTER (WHERE bucket = 'pending'),
                   COUNT(*) FILTER (WHERE bucket = 'running'),
                   COUNT(*) FILTER (WHERE bucket = 'succeeded'),
                   COUNT(*) FILTER (WHERE bucket = 'failed'),
                   MIN(unixepoch() - unixepoch(created_at)) FILTER (WHERE bucket = 'pending'),
                   MAX(unixepoch() - unixepoch(created_at)) FILTER (WHERE bucket = 'pending'),
                   COUNT(*) FILTER (WHERE deferred),
                   COUNT(*) FILTER (WHERE status = 'converted'),
                   COUNT(*) FILTER (WHERE status = 'original'),
                   COUNT(*) FILTER (WHERE retryable),
                   COUNT(*) FILTER (WHERE exhausted),
                   COUNT(*) FILTER (WHERE bucket = 'unknown')
            FROM jobs"
        ),
        [],
        |row| {
            Ok(ConversionReport {
                jobs: MediaJobsReport {
                    total: row.get(0)?,
                    pending: row.get(1)?,
                    running: row.get(2)?,
                    succeeded: row.get(3)?,
                    failed: row.get(4)?,
                    newest_pending_age_seconds: row.get(5)?,
                    oldest_pending_age_seconds: row.get(6)?,
                    recent_failures: Vec::new(),
                },
                deferred: row.get(7)?,
                converted: row.get(8)?,
                original: row.get(9)?,
                retryable: row.get(10)?,
                exhausted: row.get(11)?,
                unknown: row.get(12)?,
            })
        },
    )
}

pub const FAILURE_TIMES: &str = concat!(
    include_str!("media_status.sql"),
    r"
    SELECT COALESCE(job_id, media_id), finished_at FROM jobs
    WHERE bucket = 'failed' ORDER BY job_id DESC, media_id DESC LIMIT 5"
);

pub async fn conversion_report(pool: &SqlitePool) -> anyhow::Result<ConversionReport> {
    pool.call(|conn| {
        let tx = conn.transaction()?;
        let mut report = conversion_counts(&tx)?;
        report.jobs.recent_failures = tx.prepare(concat!(include_str!("media_status.sql"), r"
            SELECT COALESCE(j.job_id, j.media_id), j.media_id,
                   COALESCE(NULLIF(m.public_path, ''), NULLIF(m.original_filename, ''), NULLIF(m.stored_path, '')),
                   NULLIF(m.media_kind, ''),
                   unixepoch() - unixepoch(COALESCE(j.finished_at, j.created_at)),
                   j.summary
            FROM jobs j
            LEFT JOIN media m ON m.id = j.media_id
            WHERE j.bucket = 'failed'
            ORDER BY j.job_id DESC, j.media_id DESC LIMIT 5"))?
            .query_map([], |row| {
                Ok(MediaJobFailure {
                    id: row.get(0)?,
                    media_id: row.get(1)?,
                    media_path: row.get(2)?,
                    job_kind: row.get(3)?,
                    age_seconds: row.get(4)?,
                    error_summary: row.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        tx.commit()?;
        Ok(report)
    }).await
}

/// Return the most recent recorded jobs, reconciled with the conversion queue.
///
/// # Errors
/// Returns an error if the database cannot be read.
pub async fn recent_media_jobs(pool: &SqlitePool) -> anyhow::Result<Vec<(i64, String, String)>> {
    pool.call(|conn| {
        let mut stmt = conn.prepare(concat!(
            include_str!("media_status.sql"),
            r"
            SELECT job_id, status, summary FROM jobs
            WHERE job_id IS NOT NULL ORDER BY job_id DESC LIMIT 50"
        ))?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?)
    })
    .await
}

/// Count active conversions and historical jobs, including recent failures.
///
/// # Errors
/// Returns an error if the database cannot be read.
pub async fn media_jobs_report(pool: &SqlitePool) -> anyhow::Result<MediaJobsReport> {
    Ok(conversion_report(pool).await?.jobs)
}
