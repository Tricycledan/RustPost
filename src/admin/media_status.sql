-- One row per durable conversion, even if the reporting row is stale or
-- missing after a restart or canonical promotion. Aliases share this work.
WITH latest AS (
    SELECT media_id, MAX(id) AS job_id
    FROM media_jobs WHERE media_id IS NOT NULL GROUP BY media_id
), conversions AS (
    SELECT j.id AS job_id, w.media_id,
           CASE
               WHEN w.status != 'done' THEN w.status
               WHEN m.conversion_state IN ('converted', 'original') THEN m.conversion_state
               WHEN j.status IN ('converted', 'original') THEN j.status
               ELSE 'done'
           END AS status,
           w.created_at, j.finished_at, w.error AS summary,
           w.status = 'queued' AND w.run_after > unixepoch() AS deferred,
           w.status = 'failed' AND w.attempts < 9 AS retryable,
           w.status = 'failed' AND w.attempts >= 9 AS exhausted
    FROM media_work w
    JOIN media m ON m.id = w.media_id
    LEFT JOIN latest l ON l.media_id = w.media_id
    LEFT JOIN media_jobs j ON j.id = l.job_id
    UNION ALL
    -- Older conversions can predate the durable queue or their media row.
    SELECT j.id, j.media_id, j.status, j.created_at, j.finished_at, j.stderr_summary, 0, 0, 0
    FROM media_jobs j
    WHERE NOT EXISTS (SELECT 1 FROM media_work w WHERE w.media_id = j.media_id)
), jobs AS (
    SELECT *, CASE
        WHEN status IN ('pending', 'queued') THEN 'pending'
        WHEN status IN ('running', 'processing') THEN 'running'
        WHEN status IN ('succeeded', 'success', 'converted', 'original', 'done') THEN 'succeeded'
        WHEN status IN ('failed', 'error', 'fallback') THEN 'failed'
        ELSE 'unknown'
    END AS bucket
    FROM conversions
)
