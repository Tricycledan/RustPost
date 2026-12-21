use super::*;

async fn assert_pages(f: &Fixture, status: &str, counts: [i64; 4]) -> anyhow::Result<()> {
    let [pending, running, succeeded, failed] = counts;
    let report = admin::media_jobs_report(&f.state.pool).await?;
    assert_eq!(report.total, 1);
    assert_eq!(
        [
            report.pending,
            report.running,
            report.succeeded,
            report.failed
        ],
        counts
    );
    assert_eq!(report.oldest_pending_age_seconds.is_some(), pending == 1);
    assert_eq!(report.newest_pending_age_seconds.is_some(), pending == 1);
    assert_eq!(report.recent_failures.len(), usize::try_from(failed)?);
    let row = format!(
        "<td>1</td><td>{pending}</td><td>{running}</td><td>{succeeded}</td><td>{failed}</td>"
    );
    for route in ["/admin/media", "/admin/health", "/admin/storage"] {
        let (code, page) = f.request("GET", route, &[], "").await?;
        assert_eq!(code, 200);
        assert!(page.contains(&row), "{route}: {row}");
        assert!(!page.contains("other-owner.png"));
    }
    let (code, page) = f.request("GET", "/media/processing", &[], "").await?;
    assert_eq!(code, 200);
    assert!(page.contains(IMAGE));
    assert!(!page.contains("other-owner.png"));
    assert!(page.contains(&format!("{status} · ")));
    Ok(())
}

#[tokio::test]
async fn shared_claim_restarts_as_one_job_then_finishes_with_the_original() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    let mut f = Fixture::configured(settings, encoders()).await?;
    f.grant_admin().await?;
    let other =
        auth::register_user(&f.state.pool, &f.state.settings, "other", PASSWORD, false).await?;
    let session = auth::create_session(&f.state.pool, other).await?;
    upload_image(&f, &session, "other-owner.png", "publish").await?;
    upload_image(&f, &f.session, IMAGE, "publish").await?;
    assert_pages(&f, "queued", [1, 0, 0, 0]).await?;
    {
        let s = &f.state;
        // Interrupt a real claim before the converter sees it.
        let work = media::jobs::process_next(&s.pool, &s.settings, &s.paths, &s.ffmpeg);
        let interrupted = media::handoff::during(work, async {
            assert_pages(&f, "running", [0, 1, 0, 0]).await?;
            anyhow::bail!("stop after claim")
        })
        .await;
        assert_eq!(
            interrupted
                .err()
                .context("claim unexpectedly finished")?
                .to_string(),
            "stop after claim"
        );
    }
    f.restart().await?;
    let s = &f.state;
    media::jobs::recover(&s.pool).await?;
    assert_pages(&f, "queued", [1, 0, 0, 0]).await?;
    let recent = admin::recent_media_jobs(&s.pool).await?;
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].1, "queued");
    let mut unavailable = s.ffmpeg.clone();
    unavailable.available = false;
    assert!(media::jobs::process_next(&s.pool, &s.settings, &s.paths, &unavailable).await?);
    assert_pages(&f, "done", [0, 0, 1, 0]).await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn converted_work_is_successful_after_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (settings, ffmpeg) = converter(dir.path())?;
    let mut f = Fixture::configured(settings, ffmpeg).await?;
    f.grant_admin().await?;
    upload_image(&f, &f.session, IMAGE, "publish").await?;
    let s = &f.state;
    assert!(media::jobs::process_next(&s.pool, &s.settings, &s.paths, &s.ffmpeg).await?);
    f.restart().await?;
    media::jobs::recover(&f.state.pool).await?;
    assert_pages(&f, "done", [0, 0, 1, 0]).await?;
    let report = admin::reports::conversion_report(&f.state.pool).await?;
    assert_eq!((report.converted, report.original), (1, 0));
    Ok(())
}

#[tokio::test]
async fn historical_spellings_and_unknown_jobs_are_accounted_for() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    f.state
        .pool
        .call(|conn| {
            for status in [
                "pending",
                "queued",
                "processing",
                "running",
                "succeeded",
                "success",
                "done",
                "converted",
                "original",
                "error",
                "failed",
                "fallback",
                "custom-history",
            ] {
                conn.execute(
                    "INSERT INTO media_jobs(status,created_at)
                 VALUES(?1, datetime('now', CASE ?1 WHEN 'pending' THEN '-5 minutes'
                         WHEN 'queued' THEN '-1 minute' ELSE '-5 days' END))",
                    [status],
                )?;
            }
            Ok(())
        })
        .await?;
    let ids = f
        .state
        .pool
        .call(|conn| {
            let mut stmt = conn.prepare(admin::reports::FAILURE_TIMES)?;
            Ok(stmt
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    let counts = admin::reports::conversion_report(&f.state.pool).await?;
    assert_eq!(
        (counts.unknown, counts.original, counts.converted),
        (1, 1, 1)
    );
    let report = counts.jobs;
    assert_eq!(report.total, 13);
    assert_eq!(
        report.total,
        report.pending + report.running + report.succeeded + report.failed + counts.unknown
    );
    assert!(
        report
            .newest_pending_age_seconds
            .is_some_and(|age| (60..120).contains(&age))
    );
    assert_eq!(
        [
            report.pending,
            report.running,
            report.succeeded,
            report.failed
        ],
        [2, 2, 5, 3]
    );
    assert_eq!(report.recent_failures.len(), 3);
    assert!(
        ids.iter()
            .copied()
            .eq(report.recent_failures.iter().map(|job| job.id))
    );
    f.grant_admin().await?;
    let (code, page) = f.request("GET", "/admin/media", &[], "").await?;
    assert_eq!(code, 200);
    assert!(page.contains("Converted 1 · Original retained 1"));
    assert!(page.contains("Unknown history 1"));
    assert!(
        report
            .oldest_pending_age_seconds
            .is_some_and(|age| (300..360).contains(&age))
    );
    Ok(())
}
