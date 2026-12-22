//! Backups for the server subsystem.

use super::*;
use crate::render::format_bytes;

pub(super) async fn admin_backups(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    backups_page(&state, &user, &csrf, None).await
}

pub(super) async fn admin_create_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<BackupForm>,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let settings = load_deep_settings(&state).await?.settings;
    if !settings.backup.enabled {
        return backups_page(
            &state,
            &user,
            &csrf,
            Some(("error", "Backups are disabled in settings.toml.")),
        )
        .await;
    }
    let include_tor = form.include_tor_keys.is_some();
    let paths = state.paths.clone();
    let created = tokio::task::spawn_blocking(move || backup::create_backup(&paths, include_tor))
        .await
        .map_err(|err| AppError::BadRequest(format!("backup task failed: {err}")))?;
    let archive = match created {
        Ok(archive) => archive,
        Err(err) => {
            tracing::warn!(error = %err, "manual backup failed");
            let message = public_backup_error("Backup failed", &err);
            return backups_page(&state, &user, &csrf, Some(("error", &message))).await;
        }
    };
    admin::audit(
        &state.pool,
        user.id,
        "create_backup",
        archive
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup"),
    )
    .await?;
    let message = format!(
        "Backup created: {}",
        archive
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("archive")
    );
    backups_page(&state, &user, &csrf, Some(("success", &message))).await
}

pub(super) async fn admin_download_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(filename): Path<String>,
) -> AppResult<Response> {
    require_admin(&state, &headers).await?;
    let path = backup_archive_path(&state, filename.clone()).await?;
    let file = tokio::fs::File::open(&path).await?;
    let metadata = file.metadata().await?;
    let stream = futures_util::stream::try_unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            return Ok::<_, io::Error>(None);
        }
        buffer.truncate(read);
        Ok(Some((Bytes::from(buffer), file)))
    });
    let disposition = format!("attachment; filename=\"{}\"", filename.replace('"', ""));
    let mut response = Body::from_stream(stream).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-tar"),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&metadata.len().to_string())
            .map_err(|err| AppError::BadRequest(err.to_string()))?,
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|err| AppError::BadRequest(err.to_string()))?,
    );
    Ok(response)
}

pub(super) async fn admin_backup_settings_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<admin::BackupSettingsForm>,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let result = {
        let guard = state.configuration_write_lock.clone().lock_owned().await;
        let snapshot = load_deep_settings(&state).await?;
        if form.revision.as_ref() != Some(&snapshot.revision) {
            drop(guard);
            let message = "Settings changed since this form was opened. Review the latest values before saving.";
            return backups_page(&state, &user, &csrf, Some(("error", message))).await;
        }
        let current = snapshot.settings;
        let values = match admin::parse_backup_settings_form(&form, &current) {
            Ok(values) => values,
            Err(err) => {
                drop(guard);
                let message = err.to_string();
                return backups_page_submission(
                    &state,
                    &user,
                    &csrf,
                    Some(("error", &message)),
                    Some(&form),
                )
                .await;
            }
        };
        let updated = values.apply_to(&current);
        configuration::write_settings(
            &state,
            guard,
            user.id,
            "update_backup_settings",
            move |path| admin::write_backup_settings(path, &updated),
        )
        .await?
    };
    if let configuration::SaveOutcome::WriteFailed(err) = result {
        tracing::error!(error = %err, "failed to save backup settings");
        return backups_page(
            &state,
            &user,
            &csrf,
            Some((
                "error",
                "Backup settings could not be saved. Check the server logs.",
            )),
        )
        .await;
    }
    backups_page(
        &state,
        &user,
        &csrf,
        Some((
            "success",
            "Backup settings saved. The scheduler reads settings.toml on its next check.",
        )),
    )
    .await
}

/// Runtime file replacement must happen with the server stopped. Keep the
/// existing endpoint fail-closed for clients using an older admin page.
pub(super) async fn admin_restore_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Response> {
    require_admin(&state, &headers).await?;
    Err(AppError::BadRequest("Stop RustPost and restore with rustpost-cli --data-dir <directory> restore <archive.tar>, then restart. Live restore is disabled to protect active SQLite connections.".to_owned()))
}

/// Stream into the already reserved archive file, checking each chunk before writing.
pub(super) async fn write_multipart_field_to_file(
    mut field: axum::extract::multipart::Field<'_>,
    file: std::fs::File,
    max_bytes: u64,
) -> AppResult<()> {
    let mut output = tokio::fs::File::from_std(file);
    let mut written = 0u64;
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?
    {
        written = multipart::field_size_after_chunk(written, chunk.len(), max_bytes)
            .ok_or_else(|| upload_limit_error(max_bytes))?;
        output.write_all(&chunk).await?;
    }
    output.flush().await?;
    Ok(())
}

pub(super) fn upload_limit_error(limit: u64) -> AppError {
    AppError::PayloadTooLarge(format!(
        "the uploaded archive is larger than the configured {} MiB limit",
        limit / (1024 * 1024)
    ))
}

pub(super) async fn backups_page(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
    notice: Option<(&str, &str)>,
) -> AppResult<Html<String>> {
    backups_page_submission(state, user, csrf, notice, None).await
}

pub(super) async fn backups_page_submission(
    state: &AppState,
    user: &CurrentUser,
    csrf: &str,
    notice: Option<(&str, &str)>,
    submitted: Option<&admin::BackupSettingsForm>,
) -> AppResult<Html<String>> {
    let snapshot = load_deep_settings(state).await?;
    let settings = snapshot.settings;
    let paths = state.paths.clone();
    let (archives, running) = tokio::task::spawn_blocking(move || {
        let archives = backup::list_backups(&paths)?;
        Ok::<_, anyhow::Error>((archives, backup::operation_in_progress(&paths)))
    })
    .await
    .map_err(|error| AppError::BadRequest(format!("backup listing worker failed: {error}")))??;
    let notice_html =
        notice.map_or_else(String::new, |(kind, message)| render::notice(kind, message));
    let body = format!(
        "{}{}{}{}{}{}",
        notice_html,
        render::page_header(
            "Backups",
            "Create, download, schedule, and verify full-site backups. Restore requires the server to be stopped."
        ),
        render_manual_backup_panel(csrf, &settings),
        render_automatic_backup_panel(csrf, &settings, &snapshot.revision, submitted),
        render_backup_history(&archives, running, csrf),
        render_restore_panel(csrf),
    );
    Ok(Html(
        page_layout(state, Some(user), Some(csrf), "Backups", &body).await?,
    ))
}

pub(super) fn render_manual_backup_panel(csrf: &str, settings: &Settings) -> String {
    let disabled = if settings.backup.enabled {
        ""
    } else {
        " disabled"
    };
    format!(
        r#"<section class="panel admin-card" data-testid="admin-card"><h2>Manual backup</h2><p class="muted">Archives are written under the private backup directory and are available only to admins.</p><form method="post" action="/admin/backups/create"><input type="hidden" name="csrf" value="{}"><label><input type="checkbox" name="include_tor_keys" value="true"> Include Tor onion-service private keys</label><p class="muted">Leave Tor keys unchecked unless the archive storage is encrypted and access-controlled.</p><button class="primary" type="submit"{disabled}>Create backup</button></form></section>"#,
        html_escape::encode_double_quoted_attribute(csrf),
    )
}

pub(super) fn render_automatic_backup_panel(
    csrf: &str,
    settings: &Settings,
    revision: &str,
    submitted: Option<&admin::BackupSettingsForm>,
) -> String {
    let shared = admin::DeepSettingsForm::from_settings(settings);
    let fallback = admin::BackupSettingsForm {
        revision: None,
        csrf: csrf.to_owned(),
        enabled: shared.backup_enabled,
        automatic_enabled: shared.automatic_enabled,
        automatic_interval_minutes: shared.automatic_interval_minutes,
        retention_keep_last: shared.retention_keep_last,
        retention_max_age_days: shared.retention_max_age_days,
        automatic_include_tor_keys: shared.automatic_include_tor_keys,
    };
    let values = submitted.unwrap_or(&fallback);
    format!(
        r#"<section class="panel admin-card" data-testid="admin-card"><h2>Automatic backups</h2><form method="post" action="/admin/backups/settings" class="deep-settings-form"><input type="hidden" name="revision" value="{}"><input type="hidden" name="csrf" value="{}"><div class="deep-settings-field"><label for="backup-enabled">Backups enabled</label>{}</div><div class="deep-settings-field"><label for="backup-auto-enabled">Scheduled backups</label>{}</div><div class="deep-settings-field"><label for="backup-interval">Interval minutes</label><input id="backup-interval" name="automatic_interval_minutes" type="number" inputmode="numeric" min="0" step="1" value="{}"></div><div class="deep-settings-field"><label for="backup-keep">Minimum automatic backups to keep</label><input id="backup-keep" name="retention_keep_last" type="number" inputmode="numeric" min="1" max="10000" step="1" value="{}"></div><div class="deep-settings-field"><label for="backup-age">Prune older automatic backups after (days)</label><input id="backup-age" name="retention_max_age_days" type="number" inputmode="numeric" min="0" max="3650" step="1" value="{}"><p class="muted field-help">{} Manual and pre-restore backups are never pruned.</p></div><div class="deep-settings-field"><label for="backup-auto-tor">Automatic backups include Tor keys</label>{}</div><button class="primary" type="submit">Save backup settings</button></form></section>"#,
        html_escape::encode_double_quoted_attribute(
            submitted
                .and_then(|form| form.revision.as_deref())
                .unwrap_or(revision)
        ),
        html_escape::encode_double_quoted_attribute(csrf),
        bool_checkbox("backup-enabled", "enabled", values.enabled == "true"),
        bool_checkbox(
            "backup-auto-enabled",
            "automatic_enabled",
            values.automatic_enabled == "true"
        ),
        html_escape::encode_double_quoted_attribute(&values.automatic_interval_minutes),
        html_escape::encode_double_quoted_attribute(&values.retention_keep_last),
        html_escape::encode_double_quoted_attribute(&values.retention_max_age_days),
        html_escape::encode_text(
            admin::DeepSettingsField::RetentionMaxAgeDays
                .helper()
                .unwrap_or_default()
        ),
        bool_checkbox(
            "backup-auto-tor",
            "automatic_include_tor_keys",
            values.automatic_include_tor_keys == "true"
        ),
    )
}

#[test]
fn backup_retention_settings_round_trip_between_editors() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("settings.toml");
    crate::config::write_default_if_missing(&path)?;
    let mut settings = Settings::load(&path)?;
    for days in ["0", "7"] {
        let form = admin::BackupSettingsForm {
            revision: None,
            csrf: String::new(),
            enabled: "true".into(),
            automatic_enabled: "true".into(),
            automatic_interval_minutes: "1440".into(),
            retention_keep_last: "3".into(),
            retention_max_age_days: days.into(),
            automatic_include_tor_keys: "false".into(),
        };
        let values = admin::parse_backup_settings_form(&form, &settings)?;
        admin::write_backup_settings(&path, &values.apply_to(&settings))?;
        settings = Settings::load(&path)?;
        let deep = admin::DeepSettingsForm::from_settings(&settings);
        assert_eq!(deep.retention_keep_last, "3");
        assert_eq!(deep.retention_max_age_days, days);
        let panel = render_automatic_backup_panel("", &settings, "revision", None);
        assert!(panel.contains("Set 0 days to keep all automatic backups"));
    }
    Ok(())
}

pub(super) fn bool_checkbox(id: &str, name: &str, value: bool) -> String {
    let checked = if value { " checked" } else { "" };
    format!(
        r#"<input id="{}" name="{}" type="checkbox" value="true"{checked}>"#,
        html_escape::encode_double_quoted_attribute(id),
        html_escape::encode_double_quoted_attribute(name)
    )
}

pub(super) fn render_backup_history(
    archives: &[backup::BackupArchiveInfo],
    operation_running: bool,
    csrf: &str,
) -> String {
    let status = if archives.is_empty() {
        r#"<p class="muted">No backups have been created yet.</p>"#.to_owned()
    } else {
        let csrf = html_escape::encode_double_quoted_attribute(csrf);
        let rows = std::fmt::from_fn(|out| {
            for archive in archives.iter().take(20) {
                let created = archive.created_at.as_deref().unwrap_or("unknown");
                let tor_keys = archive.tor_keys_included.map_or("unknown", |included| {
                    if included { "included" } else { "excluded" }
                });
                let kind = if archive.automatic {
                    "automatic"
                } else {
                    "manual"
                };
                let manifest = if archive.manifest_valid {
                    "readable"
                } else {
                    "unreadable"
                };
                let filename = html_escape::encode_double_quoted_attribute(&archive.filename);
                write!(
                    out,
                    r#"<tr><td>{}</td><td>{kind}</td><td>{}</td><td>{}</td><td>{tor_keys}</td><td>{manifest}</td><td><a class="button-link" href="/admin/backups/download/{filename}">Download</a><form method="post" action="/admin/backups/verify"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="filename" value="{filename}"><label><input type="checkbox" name="include_tor_keys" value="true"> Allow verification of included Tor keys</label><button>Verify backup</button></form></td></tr>"#,
                    html_escape::encode_text(&archive.filename),
                    html_escape::encode_text(created),
                    format_bytes(archive.size),
                )?;
            }
            Ok(())
        });
        format!(
            r"<table><thead><tr><th>Archive</th><th>Kind</th><th>Created</th><th>Size</th><th>Tor keys</th><th>Manifest metadata</th><th>Action</th></tr></thead><tbody>{rows}</tbody></table>"
        )
    };
    let running = if operation_running {
        render::notice(
            "info",
            "A backup or restore operation is currently running.",
        )
    } else {
        String::new()
    };
    format!(
        r#"<section class="panel admin-card" data-testid="admin-card"><h2>Recent backups</h2>{running}{status}</section>"#
    )
}

#[test]
fn backup_history_limits_rows_and_escapes_metadata_and_form_fields() {
    let archives = (0..21)
        .map(|index| backup::BackupArchiveInfo {
            filename: format!("backup-\"{index}.tar"),
            path: std::path::PathBuf::new(),
            size: 512,
            automatic: index == 0,
            created_at: Some("<time>".into()),
            tor_keys_included: Some(false),
            manifest_valid: true,
        })
        .collect::<Vec<_>>();
    let html = render_backup_history(&archives, true, "a\"b");
    assert_eq!(
        html.matches(r#"action="/admin/backups/verify""#).count(),
        20
    );
    assert!(html.contains(r#"href="/admin/backups/download/backup-&quot;0.tar""#));
    assert!(html.contains(r#"name="csrf" value="a&quot;b""#));
    assert!(html.contains(r#"name="filename" value="backup-&quot;19.tar""#));
    assert!(!html.contains("backup-&quot;20.tar"));
    assert!(html.contains("<td>automatic</td><td>&lt;time&gt;</td><td>512 B</td>"));
    assert!(html.contains("<td>excluded</td><td>readable</td>"));
}

pub(super) fn render_restore_panel(_csrf: &str) -> String {
    r#"<section class="panel admin-card danger-zone" data-testid="admin-card"><h2>Restore a backup</h2><p>Stop RustPost before restoring so active connections cannot write to a replaced database. On the server, run <code>rustpost-cli --data-dir &lt;directory&gt; restore &lt;archive.tar&gt;</code>, then restart RustPost.</p><p class="muted">Restore validates paths, hashes, settings and SQLite integrity before changing runtime files, and creates a safety backup first. Add <code>--include-tor-keys</code> only when restoring an archive containing Tor private keys.</p></section>"#.to_owned()
}

pub(super) fn public_backup_error(prefix: &str, error: &anyhow::Error) -> String {
    let detail = error.to_string();
    if detail.contains('/') || detail.contains('\\') {
        format!("{prefix}. Check the server logs for details.")
    } else {
        format!("{prefix}: {detail}")
    }
}

#[derive(Deserialize)]
pub(super) struct VerifyBackupForm {
    csrf: String,
    filename: String,
    include_tor_keys: Option<String>,
}

async fn backup_archive_path(state: &AppState, filename: String) -> AppResult<std::path::PathBuf> {
    let paths = state.paths.clone();
    tokio::task::spawn_blocking(move || backup::backup_path_for_download(&paths, &filename))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|_| AppError::NotFound)
}

pub(super) async fn admin_verify_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<VerifyBackupForm>,
) -> AppResult<Html<String>> {
    let user = require_admin(&state, &headers).await?;
    validate_csrf(&state.pool, &headers, &form.csrf).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let archive = backup_archive_path(&state, form.filename.clone()).await?;
    let paths = state.paths.clone();
    let include = form.include_tor_keys.is_some();
    let result =
        tokio::task::spawn_blocking(move || backup::verify_backup(&paths, &archive, include))
            .await
            .map_err(|_| AppError::BadRequest("backup verification task failed".to_owned()))?;
    match result {
        Ok(report) => {
            admin::audit(&state.pool, user.id, "verify_backup", &form.filename).await?;
            let message = format!(
                "Backup verified: {} files, {} bytes. Database and media paths rehearsed for RustPost {}. Live data was not replaced.",
                report.files,
                report.bytes,
                crate::db::CURRENT_RELEASE
            );
            backups_page(&state, &user, &csrf, Some(("success", &message))).await
        }
        Err(error) => {
            tracing::warn!(error=%error,"backup verification failed");
            let message = public_backup_error("Backup verification failed", &error);
            backups_page(&state, &user, &csrf, Some(("error", &message))).await
        }
    }
}
