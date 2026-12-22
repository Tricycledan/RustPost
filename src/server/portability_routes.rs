//! Portability for the server subsystem.

use super::multipart::{field_size_after_chunk, read_limited_text_field};
use super::*;
use crate::render::format_bytes;
use crate::runtime::ExportGuard;
use tempfile::TempPath;

pub(super) fn routes(import_body_limit: usize) -> Router<Arc<AppState>> {
    Router::new()
        .route("/settings/export", get(export_account))
        .route(
            "/settings/import",
            get(import_account_form)
                .post(import_account)
                .layer(DefaultBodyLimit::max(import_body_limit)),
        )
}

pub(super) async fn export_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    let filename = format!(
        "rustpost-account-{}-{}.tar.gz",
        safe_filename_component(&user.username),
        Uuid::new_v4().simple()
    );
    let destination =
        state
            .paths
            .tmp_dir
            .join(format!("{}{}", portability::EXPORT_TMP_PREFIX, filename));
    // The export worker already guards its temporary sibling while writing.
    // Reserve the final name before publication and hand it to the response.
    let protection = ExportGuard::reserve(&destination)?;
    match portability::export_account_with(
        &state.pool,
        &state.paths,
        user.id,
        destination,
        portability::ArchiveLimits::from_settings(&state.settings),
        move |report| {
            let path = TempPath::try_from_path(report.archive_path)?;
            Ok(stream_staged_file(protection, path, &filename))
        },
    )
    .await
    {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!(user_id = user.id, error = %err, "account export failed");
            Err(AppError::BadRequest(err.to_string()))
        }
    }
}

/// Validates a value for use inside an attachment filename.
pub(super) fn safe_filename_component(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        .take(32)
        .collect()
}

fn remove_staged_archive(path: TempPath) {
    // Never replace an import result or a stream error with a cleanup error.
    match path.close() {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(
            diagnostic = crate::console::operations::failure_reason(&error.into()),
            "temp file cleanup failed"
        ),
    }
}

async fn close_staged_archive(path: TempPath) {
    if let Err(error) = tokio::task::spawn_blocking(move || remove_staged_archive(path)).await {
        tracing::warn!(%error, "temp cleanup worker failed");
    }
}

// Fields drop in declaration order on cancellation, including before the
// first poll and after the last data frame without a separate EOF poll.
struct Download<R> {
    reader: R,
    path: TempPath,
    _protection: ExportGuard,
}

impl<R: io::Read + Send + 'static> Download<R> {
    fn read_chunk(mut self) -> io::Result<Option<(Bytes, Self)>> {
        let mut buffer = vec![0u8; 64 * 1024];
        match self.reader.read(&mut buffer) {
            Ok(read) if read > 0 => {
                buffer.truncate(read);
                Ok(Some((Bytes::from(buffer), self)))
            }
            end => {
                drop(self.reader);
                remove_staged_archive(self.path);
                end.map(|_| None)
            }
        }
    }

    fn into_body(self) -> Body {
        // Keep the file and its cleanup together in the blocking task. A
        // cancelled async read can otherwise outlive the owning body.
        Body::from_stream(futures_util::stream::try_unfold(
            self,
            |download| async move {
                tokio::task::spawn_blocking(move || download.read_chunk())
                    .await
                    .map_err(io::Error::other)?
            },
        ))
    }
}

fn stream_staged_file(
    protection: ExportGuard,
    path: TempPath,
    download_name: &str,
) -> AppResult<Response> {
    let download = Download {
        reader: std::fs::File::open(&path)?,
        path,
        _protection: protection,
    };
    let metadata = download.reader.metadata()?;
    let disposition = format!(
        "attachment; filename=\"{}\"",
        download_name.replace('"', "")
    );
    let mut response = download.into_body().into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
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

#[cfg(test)]
mod download_tests;

pub(super) async fn import_account_form(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Html<String>> {
    let user = require_active_user(&state, &headers).await?;
    let csrf = form_csrf(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let instance = instance::load(&state.pool).await?;
    let body = if instance.maintenance_mode && !user.is_admin {
        format!(
            r#"<section class="panel"><h1>Import account archive</h1>{}</section>"#,
            render::notice(
                "error",
                instance
                    .maintenance_notice()
                    .unwrap_or(instance::DEFAULT_MAINTENANCE_MESSAGE)
            )
        )
    } else {
        render_import_account_form(
            &csrf,
            user.must_change_password,
            state.settings.accounts.max_archive_upload_bytes,
            state.settings.accounts.max_archive_expanded_bytes,
        )
    };
    Ok(Html(
        page_layout(&state, Some(&user), Some(&csrf), "Import account", &body).await?,
    ))
}

pub(super) fn render_import_account_form(
    csrf: &str,
    forced_password_change: bool,
    max_upload_bytes: u64,
    max_expanded_bytes: u64,
) -> String {
    let disabled = if forced_password_change {
        r#"<p class="settings-section-help">Finish the required password change before importing an archive.</p>"#
    } else {
        ""
    };
    format!(
        r#"<section class="panel" data-testid="import-account-panel"><h1>Import account archive</h1><p>Import a RustPost account archive that you exported from another instance. The archive adds posts, media, muted words, and outgoing follows to your account. Usernames, passwords, administrator flags, and sessions in an archive are ignored.</p>{}{disabled}<form method="post" action="/settings/import" enctype="multipart/form-data"><input type="hidden" name="csrf" value="{}"><label for="account_archive">RustPost account archive (.tar.gz)</label><input id="account_archive" name="archive" type="file" accept=".tar.gz,application/gzip" required><p class="muted">Maximum compressed archive size: {}. Maximum expanded media size: {}. Limits are enforced while the archive is streamed.</p><div class="actions"><button type="submit">Import archive</button></div></form><p><a class="button-link" href="/settings">Back to settings</a></p></section>"#,
        render::notice(
            "info",
            "Follows to protected accounts become pending requests and still require approval.",
        ),
        html_escape::encode_double_quoted_attribute(csrf),
        format_bytes(max_upload_bytes),
        format_bytes(max_expanded_bytes),
    )
}

pub(super) async fn import_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> AppResult<Response> {
    let user = require_active_user(&state, &headers).await?;
    // The guard keeps runtime temp cleanup from removing this operation's
    // staged upload or export archive while it is in flight.
    let _operation = crate::runtime::begin_temp_operation();
    // Reject over-budget uploads early without charging unverified forms.
    let limit = rate_limit::Limit::new(
        rate_limit::Scope::Post,
        user_actor(user.id),
        state.settings.moderation.posts_per_minute,
    )
    .preflight(&state.pool)
    .await?;
    let staged = stage_account_import(&state, &headers, multipart).await?;
    // Charge the shared posting budget only after the complete multipart form
    // passes CSRF validation (including duplicate fields). The atomic check
    // still arbitrates concurrent imports/posts; TempPath cleans up a loser.
    limit.check_and_record(&state.pool).await?;
    let report =
        portability::import_account(&state.pool, &state.paths, &state.settings, user.id, &staged)
            .await;
    close_staged_archive(staged).await;
    match report {
        Ok(report) => {
            let csrf = form_csrf(&state, &headers)
                .await?
                .ok_or(AppError::Unauthorized)?;
            let body = render_import_report(&report, &csrf);
            Ok(
                Html(
                    page_layout(&state, Some(&user), Some(&csrf), "Import complete", &body).await?,
                )
                .into_response(),
            )
        }
        Err(err) => {
            tracing::warn!(user_id = user.id, error = %err, "account import failed");
            let csrf = form_csrf(&state, &headers)
                .await?
                .ok_or(AppError::Unauthorized)?;
            let body = format!(
                r"{}{}",
                render::notice("error", &err.to_string()),
                render_import_account_form(
                    &csrf,
                    user.must_change_password,
                    state.settings.accounts.max_archive_upload_bytes,
                    state.settings.accounts.max_archive_expanded_bytes,
                )
            );
            Ok((
                StatusCode::BAD_REQUEST,
                Html(page_layout(&state, Some(&user), Some(&csrf), "Import account", &body).await?),
            )
                .into_response())
        }
    }
}

pub(super) async fn stage_account_import(
    state: &AppState,
    headers: &HeaderMap,
    mut multipart: Multipart,
) -> AppResult<TempPath> {
    /// Smallest accepted `csrf` field; larger values are rejected so a
    /// malicious request cannot make the server buffer an arbitrary string.
    const MAX_CSRF_FIELD_BYTES: u64 = 4 * 1024;
    /// Bound for unrelated multipart fields that are drained and ignored.
    const MAX_IGNORED_FIELD_BYTES: u64 = 64 * 1024;

    let mut csrf: Option<String> = None;
    let mut staged = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?
    {
        let name = field.name().unwrap_or_default();
        if name == "csrf" {
            if csrf.is_some() {
                return Err(AppError::Csrf);
            }
            csrf = Some(read_limited_text_field(&mut field, MAX_CSRF_FIELD_BYTES).await?);
            continue;
        }
        if name != "archive" || field.file_name().is_none() {
            drain_limited_field(&mut field, MAX_IGNORED_FIELD_BYTES).await?;
            continue;
        }
        let csrf_token = csrf.as_deref().ok_or(AppError::Forbidden)?;
        validate_csrf(&state.pool, headers, csrf_token).await?;
        if staged.is_some() {
            return Err(AppError::BadRequest(
                "only one archive can be imported at a time".to_owned(),
            ));
        }
        let directory = state.paths.tmp_dir.clone();
        let (file, path) = tokio::task::spawn_blocking(move || {
            tempfile::Builder::new()
                .prefix(portability::IMPORT_TMP_PREFIX)
                .suffix(".tar.gz")
                .tempfile_in(directory)
        })
        .await
        .map_err(anyhow::Error::from)??
        .into_parts();
        let written = write_multipart_field_to_file(
            field,
            file,
            state.settings.accounts.max_archive_upload_bytes,
        )
        .await;
        match written {
            Ok(()) => staged = Some(path),
            Err(err) => {
                close_staged_archive(path).await;
                return Err(err);
            }
        }
    }
    let token = csrf.as_deref().ok_or(AppError::Csrf)?;
    validate_csrf(&state.pool, headers, token).await?;
    staged.ok_or_else(|| AppError::BadRequest("choose a RustPost account archive".to_owned()))
}

/// Drains an ignored multipart field while enforcing a small cap.
pub(super) async fn drain_limited_field(
    field: &mut axum::extract::multipart::Field<'_>,
    max_bytes: u64,
) -> AppResult<()> {
    let mut read = 0u64;
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| AppError::BadRequest(err.to_string()))?
    {
        read = field_size_after_chunk(read, chunk.len(), max_bytes).ok_or_else(|| {
            AppError::BadRequest("a multipart form field is too large".to_owned())
        })?;
    }
    Ok(())
}

pub(super) fn render_import_report(report: &portability::ImportReport, csrf: &str) -> String {
    format!(
        r#"<section class="panel" data-testid="import-report"><h1>Import complete</h1><dl><dt>Archive account</dt><dd>@{}</dd><dt>Posts imported</dt><dd>{}</dd><dt>Media imported</dt><dd>{}</dd><dt>Follows added</dt><dd>{}</dd><dt>Follow requests pending approval</dt><dd>{}</dd><dt>Follows skipped</dt><dd>{}</dd><dt>Post references unresolved</dt><dd>{}</dd><dt>Muted words imported</dt><dd>{}</dd><dt>Profile fields applied</dt><dd>{}</dd><dt>Profile fields kept</dt><dd>{}</dd></dl><p><a class="button-link" href="/settings">Back to settings</a></p>{}</section>"#,
        html_escape::encode_text(&report.archive_username),
        report.posts_imported,
        report.media_imported,
        report.follows_imported,
        report.follows_pending,
        report.follows_skipped,
        report.post_references_dropped,
        report.muted_words_imported,
        report.profile_fields_applied,
        report.profile_fields_skipped,
        small_form(
            "/settings/import",
            csrf,
            "Import another archive",
            "Import another account archive"
        ),
    )
}
