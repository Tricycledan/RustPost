//! Administrator-only storage, media and health reports.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Html;

use crate::admin::reports::{ConversionReport, conversion_report, storage_report};
use crate::error::{AppError, Result as AppResult};
use crate::media;
use crate::render::format_bytes;
use crate::server::{AppState, form_csrf, page_layout, require_admin};

pub(super) async fn admin_storage(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers).await?;
    let report = storage_report(&state.pool).await?;
    let path = state.paths.data_dir.clone();
    let available =
        tokio::task::spawn_blocking(move || crate::storage_limits::available_space(&path))
            .await
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let free = available.map_or_else(
        |_| "Unavailable; review the filesystem and storage settings.".to_owned(),
        format_bytes,
    );
    let quota = |value| {
        if value == 0 {
            "Unlimited".to_owned()
        } else {
            format_bytes(value)
        }
    };
    let mut body = format!(
        r#"<section class="panel"><h1>Storage</h1><p>Quotas count uploaded bytes per media record, including drafts and duplicate uploads. They are separate from free disk space. Free-space checks do not reserve capacity: concurrent uploads, conversions, backup, or verification can consume the same headroom. Active limits are shown below; restart after changing storage settings.</p><dl><dt>Logical uploaded bytes</dt><dd>{}</dd><dt>Uploads in progress</dt><dd>{}</dd><dt>Available filesystem space</dt><dd>{free}</dd><dt>Free-space admission target</dt><dd>{}</dd><dt>Instance upload quota</dt><dd>{}</dd><dt>Per-account upload quota</dt><dd>{}</dd></dl><p><a href="/admin/deep-settings">Change storage settings</a></p><h2>Largest accounts</h2>"#,
        format_bytes(report.used_bytes),
        format_bytes(report.reserved),
        format_bytes(state.settings.storage.min_free_bytes),
        quota(state.settings.storage.max_upload_bytes),
        quota(state.settings.storage.max_user_upload_bytes)
    );
    for (name, bytes) in report.owners {
        let _ = write!(
            body,
            "<p>{}: {}</p>",
            html_escape::encode_double_quoted_attribute(&name),
            format_bytes(u64::try_from(bytes).map_err(|e| AppError::BadRequest(e.to_string()))?)
        );
    }
    body.push_str("<h2>Media jobs</h2>");
    body.push_str(&render_media_jobs_summary(&report.conversions));
    body.push_str("</section>");
    Ok(Html(
        page_layout(&state, Some(&user), csrf.as_deref(), "Storage", &body).await?,
    ))
}

pub(super) async fn admin_health(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let media_jobs = conversion_report(&state.pool).await?;
    let jobs = render_media_jobs_report(&media_jobs);
    let schema = crate::db::schema_report(&state.pool).await?;
    let schema_version = if schema.is_compatible() {
        schema
            .version()
            .map_or_else(|| "unknown".to_owned(), |version| version.to_string())
    } else {
        "incompatible".to_owned()
    };
    let schema_summary = if schema.is_compatible() {
        schema.summary()
    } else {
        format!("INCOMPATIBLE: {}", schema.summary())
    };
    let onion = state
        .tor
        .onion_address()
        .unwrap_or_else(|| "unavailable".to_owned());
    let tor_error = state.tor.error().unwrap_or_else(|| "none".to_owned());
    let bootstrap = state
        .tor
        .bootstrap_status()
        .unwrap_or_else(|| "unavailable".to_owned());
    let enabled = |kind| media::jobs::conversion_requested(&state.settings, &state.ffmpeg, kind);
    let body = format!(
        r#"<section class="panel admin-card" data-testid="admin-card"><h1>Site health</h1><dl><dt>DB path</dt><dd>{}</dd><dt>DB schema version</dt><dd>{}</dd><dt>DB diagnostics</dt><dd>{}</dd><dt>Upload path</dt><dd>{}</dd><dt>Media path</dt><dd>{}</dd><dt>Logs path</dt><dd>{}</dd><dt>Backup path</dt><dd>{}</dd><dt>FFmpeg</dt><dd>{}</dd><dt>WebP images and thumbnails</dt><dd>{}</dd><dt>WebM video (VP9 + Opus)</dt><dd>{}</dd><dt>Tor</dt><dd>{}</dd><dt>Tor enabled</dt><dd>{}</dd><dt>Tor service active</dt><dd>{}</dd><dt>Tor bootstrap</dt><dd>{}</dd><dt>Tor error</dt><dd>{}</dd><dt>Onion address</dt><dd>{}</dd><dt>Anonymous mode</dt><dd>{}</dd><dt>Registration</dt><dd>{}</dd></dl><h2>Recent media jobs</h2>{}</section>"#,
        html_escape::encode_text(&state.paths.database_path.display().to_string()),
        html_escape::encode_text(&schema_version),
        html_escape::encode_text(&schema_summary),
        html_escape::encode_text(&state.paths.uploads_originals.display().to_string()),
        html_escape::encode_text(&state.paths.uploads_images.display().to_string()),
        html_escape::encode_text(&state.paths.logs_dir.display().to_string()),
        html_escape::encode_text(&state.paths.backups_dir.display().to_string()),
        html_escape::encode_text(&state.ffmpeg.summary()),
        if enabled(media::MediaKind::Image) {
            "Enabled"
        } else {
            "Original images retained"
        },
        if enabled(media::MediaKind::Video) {
            "Enabled"
        } else {
            "Original videos retained, including silent videos"
        },
        html_escape::encode_text(&state.tor.summary()),
        state.tor.enabled(),
        state.tor.running(),
        html_escape::encode_text(&bootstrap),
        html_escape::encode_text(&tor_error),
        html_escape::encode_text(&onion),
        state.settings.accounts.anonymous_mode_enabled,
        state.settings.accounts.registration_enabled,
        jobs
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Site health", &body).await?,
    ))
}

pub(super) async fn admin_media(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let jobs = conversion_report(&state.pool).await?;
    let body = format!(
        r#"<section class="panel admin-card" data-testid="admin-card"><h1>Media jobs</h1>{}</section>"#,
        render_media_jobs_report(&jobs)
    );
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Media jobs", &body).await?,
    ))
}

fn render_media_jobs_summary(counts: &ConversionReport) -> String {
    let report = &counts.jobs;
    if report.total == 0 {
        return r#"<p class="muted">No media jobs yet.</p>"#.to_owned();
    }

    let mut out = String::new();
    let pending_age = match (
        report.newest_pending_age_seconds,
        report.oldest_pending_age_seconds,
    ) {
        (Some(newest), Some(oldest)) => {
            format!(
                "{} newest / {} oldest",
                format_age(newest),
                format_age(oldest)
            )
        }
        _ => "none".to_owned(),
    };
    let _ = write!(
        out,
        r"<table><thead><tr><th>Total</th><th>Pending</th><th>Running</th><th>Succeeded</th><th>Failed</th><th>Pending age</th></tr></thead><tbody><tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr></tbody></table>",
        report.total,
        report.pending,
        report.running,
        report.succeeded,
        report.failed,
        html_escape::encode_text(&pending_age),
    );

    let _ = write!(
        out,
        r#"<p class="muted">Delayed retries {} · Converted {} · Original retained {} · Failures with attempts left {} · Retry limit reached {} · Unknown history {}</p>"#,
        counts.deferred,
        counts.converted,
        counts.original,
        counts.retryable,
        counts.exhausted,
        counts.unknown
    );

    out
}

fn render_media_jobs_report(counts: &ConversionReport) -> String {
    let report = &counts.jobs;
    let mut out = render_media_jobs_summary(counts);
    if report.total == 0 {
        return out;
    }
    if report.recent_failures.is_empty() {
        if report.failed == 0 {
            out.push_str(r#"<p class="muted">No recent media job failures.</p>"#);
        }
        return out;
    }

    out.push_str(
        r"<h2>Recent failures</h2><table><thead><tr><th>Job</th><th>Media</th><th>Kind</th><th>Age</th><th>Error</th></tr></thead><tbody>",
    );
    for failure in &report.recent_failures {
        let media = failure
            .media_path
            .as_deref()
            .map(|path| compact_text(path, 48))
            .or_else(|| failure.media_id.map(|id| format!("#{id}")))
            .unwrap_or_else(|| "unknown".to_owned());
        let kind = failure.job_kind.as_deref().unwrap_or("media");
        let age = failure
            .age_seconds
            .map_or_else(|| "unknown".to_owned(), format_age);
        let error = compact_text(&failure.error_summary, 80);
        let _ = write!(
            out,
            r"<tr><td>#{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            failure.id,
            html_escape::encode_text(&media),
            html_escape::encode_text(kind),
            html_escape::encode_text(&age),
            html_escape::encode_text(&error),
        );
    }
    out.push_str("</tbody></table>");
    out
}

fn compact_text(input: &str, max_chars: usize) -> String {
    let compact = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        return compact;
    }

    let take = max_chars.saturating_sub(3);
    let mut shortened = compact.chars().take(take).collect::<String>();
    shortened.push_str("...");
    shortened
}

fn format_age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 48 {
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}
