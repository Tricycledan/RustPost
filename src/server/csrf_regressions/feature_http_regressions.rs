//! Exercise the production router and multipart ownership boundaries.

use super::*;
use anyhow::Context as _;
use base64::Engine as _;

mod attachment_forms;
mod composer_errors;
mod media_names;
mod post_settings;
mod rate_limits;
mod recovery;

fn png() -> anyhow::Result<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO/aY9sAAAAASUVORK5CYII=")?)
}

fn multipart(fields: &[(&str, String)], image: Option<&[u8]>) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(format!("--feature-boundary\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    if let Some(bytes) = image {
        body.extend_from_slice(b"--feature-boundary\r\nContent-Disposition: form-data; name=\"media\"; filename=\"feature.png\"\r\nContent-Type: image/png\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--feature-boundary--\r\n");
    body
}

const FORM: &str = "Content-Type: application/x-www-form-urlencoded\r\n";

impl Fixture {
    async fn grant_admin(&self) -> anyhow::Result<()> {
        let user = self.user_id;
        self.state
            .pool
            .call(move |conn| {
                conn.execute("UPDATE users SET is_admin = 1 WHERE id = ?", [user])?;
                Ok(())
            })
            .await
    }

    async fn count(&self, table: &'static str) -> anyhow::Result<i64> {
        self.state
            .pool
            .call(move |conn| {
                Ok(
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })?,
                )
            })
            .await
    }
}

const MULTIPART: &str = "Content-Type: multipart/form-data; boundary=feature-boundary\r\n";

async fn raw(
    f: &Fixture,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: &[u8],
    headers: &str,
) -> anyhow::Result<(u16, Vec<u8>)> {
    let mut socket = tokio::net::TcpStream::connect(f.address).await?;
    let cookie = cookie.map_or_else(String::new, |c| format!("Cookie: rustpost_session={c}\r\n"));
    let request = format!(
        "{method} {path} HTTP/1.0\r\nHost: {}\r\n{cookie}Connection: close\r\nContent-Length: {}\r\n{headers}\r\n",
        f.address,
        body.len()
    );
    // Keep short requests in one write so an early HTTP rejection cannot
    // race a separately written body on a connection about to close.
    let mut request = request.into_bytes();
    request.extend_from_slice(body);
    socket.write_all(&request).await?;
    let mut response = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        socket.read_to_end(&mut response),
    )
    .await??;
    let text = String::from_utf8_lossy(&response);
    let status = text
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("missing status"))?
        .parse()?;
    Ok((status, response))
}

#[tokio::test]
async fn export_cleans_up_after_download_or_cancelled_worker_handoff() -> anyhow::Result<()> {
    use tokio::sync::oneshot;

    let fixture = Fixture::new(7, 10).await?;
    let initial = fixture.files()?;
    let (status, response) = raw(
        &fixture,
        "GET",
        "/settings/export",
        Some(&fixture.session.token),
        &[],
        "",
    )
    .await?;
    assert_eq!(status, 200);
    assert!(
        response
            .windows(6)
            .any(|bytes| bytes == b"\r\n\r\n\x1f\x8b")
    );
    assert_eq!(fixture.files()?, initial);

    let state = &fixture.state;
    let archive = state.paths.tmp_dir.join("account-export-cancelled.tar.gz");
    let (installed, ready) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    let export = portability::export_account_with(
        &state.pool,
        &state.paths,
        fixture.user_id,
        archive.clone(),
        portability::ArchiveLimits::from_settings(&state.settings),
        move |report| {
            let path = tempfile::TempPath::try_from_path(report.archive_path)?;
            installed
                .send(())
                .map_err(|()| anyhow::anyhow!("request already gone"))?;
            wait.blocking_recv()?;
            Ok(path)
        },
    );
    // Drop the request while the blocking worker still owns the completed archive.
    tokio::select! {
        signal = ready => signal?,
        result = export => anyhow::bail!("export finished before handoff: {result:?}"),
    }
    assert!(archive.try_exists()?);
    resume
        .send(())
        .map_err(|()| anyhow::anyhow!("export worker stopped"))?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match archive.try_exists() {
                Ok(false) => return Ok(()),
                Ok(true) => {}
                // Windows denies access to a file whose deletion is under way.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(error) => return Err(error),
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    assert_eq!(fixture.files()?, initial);
    Ok(())
}

fn settings_preview_form(page: &str, values: &admin::DeepSettingsValues) -> anyhow::Result<String> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("csrf", &hidden_value(page, "csrf")?)
        .append_pair("revision", &hidden_value(page, "revision")?)
        .append_pair("intent", "preview");
    for field in admin::DeepSettingsField::ALL {
        form.append_pair(field.form_name(), &values.form_value(field));
    }
    Ok(form.finish())
}

fn settings_confirmation_form(preview: &str) -> anyhow::Result<String> {
    let mut confirm = url::form_urlencoded::Serializer::new(String::new());
    for name in ["csrf", "revision", "intent"]
        .into_iter()
        .chain(admin::DeepSettingsField::ALL.map(admin::DeepSettingsField::form_name))
    {
        confirm.append_pair(
            name,
            &html_escape::decode_html_entities(&hidden_value(preview, name)?),
        );
    }
    Ok(confirm.finish())
}

#[tokio::test]
async fn deep_settings_preview_and_confirm_storage_on_restart() -> anyhow::Result<()> {
    const PATH: &str = "/admin/deep-settings";
    let f = Fixture::new(30, 10).await?;
    f.grant_admin().await?;
    let paths = &f.state.paths;
    let generated = f.directory.path().join("generated.toml");
    crate::config::write_default_if_missing(&generated)?;
    std::fs::copy(&generated, &paths.settings_path)?;
    let original = std::fs::read(&generated)?;
    let (status, page) = f.request("GET", PATH, b"", "").await?;
    assert_eq!(status, 200);
    let mut values = admin::DeepSettingsValues::from_settings(&Settings::load(&generated)?);
    values.storage_max_upload_bytes = 4096;
    let form = settings_preview_form(&page, &values)?;
    let (status, preview) = f.form(PATH, &form, "").await?;
    assert_eq!(status, 200);
    assert!(preview.contains("Instance upload quota"));
    assert_eq!(std::fs::read(&paths.settings_path)?, original);

    let confirm = settings_confirmation_form(&preview)?;
    let invalid = confirm.replace(
        "storage_max_upload_bytes=4096",
        "storage_max_upload_bytes=-1",
    );
    let (_, rejected) = f.form(PATH, &invalid, "").await?;
    assert!(rejected.contains("Instance upload quota must not be negative"));
    assert_eq!(std::fs::read(&paths.settings_path)?, original);
    let (status, saved) = f.form(PATH, &confirm, "").await?;
    assert_eq!(status, 200);
    assert!(saved.contains("Settings saved successfully"));
    assert!(saved.contains("Restart pending. Running value: 0."));
    assert_eq!(f.state.settings.storage.max_upload_bytes, 0);
    let (_, stale) = f.form(PATH, &confirm, "").await?;
    assert!(stale.contains("Settings changed since this form was opened"));
    assert_eq!(
        hidden_value(&stale, "revision")?,
        hidden_value(&saved, "revision")?
    );
    assert_eq!(f.count("admin_audit_log").await?, 1);
    let restarted = crate::config::Config::load(Some(&paths.data_dir), None, false)?;
    assert_eq!(restarted.settings.storage.max_upload_bytes, 4096);
    Ok(())
}

#[tokio::test]
async fn deep_settings_proxy_and_onion_help_and_no_script_round_trip() -> anyhow::Result<()> {
    const PATH: &str = "/admin/deep-settings";
    let f = Fixture::with_settings(Settings::default()).await?;
    f.grant_admin().await?;
    let path = &f.state.paths.settings_path;
    let original = format!(
        "# Local proxy configuration\n{}",
        std::fs::read_to_string(path)?
    );
    std::fs::write(path, &original)?;
    let (status, page) = f.request("GET", PATH, b"", "").await?;
    assert_eq!(status, 200);
    for phrase in [
        "direct peer",
        "X-Forwarded-Proto",
        "X-Forwarded-For",
        "right to left",
        "Onion requests ignore",
        "terminal display only",
        "links remain relative",
        "Must remain blank",
        "running Arti service",
    ] {
        assert!(page.contains(phrase), "missing help about {phrase}");
    }
    assert!(!page.contains("ignores forwarded IP headers"));
    assert!(!page.contains("Optional 56-character"));
    let legacy = page
        .split_once(r#"id="deep-display_onion_address""#)
        .context("legacy field")?
        .1
        .split_once('>')
        .context("input")?
        .0;
    assert!(legacy.contains(r#"name="display_onion_address""#));
    assert!(legacy.contains(r#"value="""#) && legacy.contains("readonly"));
    assert!(!legacy.contains("disabled"));

    let mut values = admin::DeepSettingsValues::from_settings(&f.state.settings);
    values.trusted_proxy_cidrs = vec!["192.0.2.8".to_owned(), "2001:db8:1::/48".to_owned()];
    "https://social.example.com".clone_into(&mut values.public_url);
    let form = settings_preview_form(&page, &values)?;
    let (status, preview) = f.form(PATH, &form, "").await?;
    assert_eq!(status, 200);
    assert_eq!(hidden_value(&preview, "display_onion_address")?, "");
    assert_eq!(
        hidden_value(&preview, "trusted_proxy_cidrs")?,
        values.trusted_proxy_cidrs.join("\n")
    );
    let confirm = settings_confirmation_form(&preview)?;
    let invalid = confirm.replace(
        "display_onion_address=",
        "display_onion_address=custom.onion",
    );
    let (_, rejected) = f.form(PATH, &invalid, "").await?;
    assert!(rejected.contains("Legacy onion address must remain blank"));
    assert!(rejected.contains(
        r#"deep-display_onion_address-help settings-error" aria-invalid="true" value="" readonly"#
    ));
    assert_eq!(std::fs::read_to_string(path)?, original);
    let (status, saved) = f.form(PATH, &confirm, "").await?;
    assert_eq!(status, 200);
    assert!(saved.contains("Settings saved successfully"));
    assert_eq!(f.count("admin_audit_log").await?, 1);
    assert!(std::fs::read_to_string(path)?.starts_with("# Local proxy configuration\n"));
    assert_eq!(f.state.settings.server.public_url, "");
    let updated = Settings::load(path)?;
    assert_eq!(updated.server.public_url, values.public_url);
    assert_eq!(
        updated.server.trusted_proxy_cidrs,
        values.trusted_proxy_cidrs
    );
    assert_eq!(updated.tor.display_onion_address, "");
    Ok(())
}

#[tokio::test]
async fn disconnected_settings_save_keeps_both_locks_through_the_write() -> anyhow::Result<()> {
    use tokio::sync::oneshot;
    use tokio::time::{Duration, timeout};

    let f = Fixture::new(30, 10).await?;
    let state = f.state.clone();
    let user = f.user_id;
    let (started, writing) = oneshot::channel();
    let (finish, resume) = oneshot::channel();
    let save = tokio::spawn(async move {
        let guard = state.configuration_write_lock.clone().lock_owned().await;
        let mut settings = state.settings.clone();
        settings.backup.retention_keep_last = 17;
        configuration::write_settings(&state, guard, user, "update_backup_settings", move |path| {
            started
                .send(())
                .map_err(|()| anyhow::anyhow!("test stopped"))?;
            resume.blocking_recv()?;
            admin::write_backup_settings(path, &settings)
        })
        .await
    });
    timeout(Duration::from_secs(10), writing).await??;
    save.abort();
    assert!(matches!(save.await, Err(err) if err.is_cancelled()));
    assert!(f.state.configuration_write_lock.try_lock().is_err());
    assert!(crate::runtime::snapshot_lease(&f.state.paths, true).is_err());
    finish
        .send(())
        .map_err(|()| anyhow::anyhow!("save worker stopped"))?;
    let _guard = timeout(
        Duration::from_secs(10),
        f.state.configuration_write_lock.lock(),
    )
    .await?;
    assert_eq!(
        Settings::load(&f.state.paths.settings_path)?
            .backup
            .retention_keep_last,
        17
    );
    assert_eq!(f.count("admin_audit_log").await?, 1);
    Ok(())
}

#[tokio::test]
async fn maintenance_allows_only_admins_to_open_and_submit_imports() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let archive = f.archive().await?;
    let (body, headers) = super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("archive", Some("account.tar.gz"), &archive),
    ]);
    instance::save_maintenance(&f.state.pool, true, "Paused").await?;
    let path = "/settings/import";
    let (_, page) = f.request("GET", path, &[], "").await?;
    assert!(page.contains("Paused"));
    assert!(!page.contains("import-account-panel"));
    assert_eq!(f.request("POST", path, &body, headers).await?.0, 503);
    f.grant_admin().await?;
    let (_, page) = f.request("GET", path, &[], "").await?;
    assert!(page.contains("import-account-panel"));
    let (code, report) = f.request("POST", path, &body, headers).await?;
    assert_eq!(code, 200);
    assert!(report.contains("Import complete"));
    Ok(())
}

#[tokio::test]
async fn backup_download_requires_admin_and_preserves_the_archive() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let path = f.state.paths.backups_dir.join("rustpost-fixture.tar");
    let bytes = vec![0xab; 64 * 1024 + 1];
    std::fs::write(&path, &bytes)?;
    let download = "/admin/backups/download/rustpost-fixture.tar";
    let cookie = Some(f.session.token.as_str());
    assert_eq!(raw(&f, "GET", download, cookie, &[], "").await?.0, 403);
    f.grant_admin().await?;
    let (status, response) = raw(&f, "GET", download, cookie, &[], "").await?;
    assert_eq!(status, 200);
    assert!(response.ends_with(&bytes));
    assert_eq!(std::fs::read(path)?, bytes);
    let missing = "/admin/backups/download/rustpost-missing.tar";
    assert_eq!(raw(&f, "GET", missing, cookie, &[], "").await?.0, 404);
    Ok(())
}

#[tokio::test]
async fn backup_settings_save_requires_admin_and_preserves_other_settings() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let path = "/admin/backups/settings";
    let form = format!(
        "csrf={}&enabled=true&automatic_enabled=true&automatic_interval_minutes=720&retention_keep_last=4&retention_max_age_days=8",
        f.session.csrf_token
    );
    let original = std::fs::read(&f.state.paths.settings_path)?;
    assert_eq!(f.form(path, &form, "").await?.0, 403);
    assert_eq!(std::fs::read(&f.state.paths.settings_path)?, original);
    f.grant_admin().await?;
    let (_, panel) = f.request("GET", "/admin/backups", &[], "").await?;
    let revision = hidden_value(&panel, "revision")?;
    let form = format!("{form}&revision={revision}");
    let invalid = form.replace("retention_keep_last=4", "retention_keep_last=0");
    let (_, rejected) = f.form(path, &invalid, "").await?;
    assert!(!rejected.contains("Backup settings saved."));
    assert_eq!(std::fs::read(&f.state.paths.settings_path)?, original);
    let (status, saved) = f.form(path, &form, "").await?;
    assert_eq!(status, 200);
    assert!(saved.contains("Backup settings saved."));
    let updated = Settings::load(&f.state.paths.settings_path)?;
    assert_eq!(updated.backup.retention_keep_last, 4);
    assert_eq!(updated.backup.retention_max_age_days, 8);
    assert_eq!(updated.moderation.posts_per_minute, 10);
    let revision = hidden_value(&saved, "revision")?;
    let stale = format!(
        "csrf={}&revision={revision}&enabled=true&automatic_enabled=true&automatic_interval_minutes=5&retention_keep_last=4&retention_max_age_days=8",
        f.session.csrf_token
    );
    let deep = "/admin/deep-settings";
    let (_, editor) = f.request("GET", deep, &[], "").await?;
    let mut values = admin::DeepSettingsValues::from_settings(&updated);
    values.retention_keep_last = 3;
    values.retention_max_age_days = 0;
    let (_, preview) = f
        .form(deep, &settings_preview_form(&editor, &values)?, "")
        .await?;
    let (_, confirmed) = f
        .form(deep, &settings_confirmation_form(&preview)?, "")
        .await?;
    assert!(confirmed.contains("Settings saved successfully"));
    let newer = std::fs::read(&f.state.paths.settings_path)?;
    let (_, conflict) = f.form(path, &stale, "").await?;
    assert!(conflict.contains("Settings changed since this form was opened"));
    assert_eq!(std::fs::read(&f.state.paths.settings_path)?, newer);
    assert_eq!(f.count("admin_audit_log").await?, 2);
    Ok(())
}

#[tokio::test]
async fn guest_register_link_tracks_active_registration_policy() -> anyhow::Result<()> {
    for enabled in [false, true] {
        let mut settings = Settings::default();
        settings.accounts.registration_enabled = enabled;
        let f = Fixture::with_settings(settings).await?;
        let (code, page) = raw(&f, "GET", "/home", None, &[], "").await?;
        assert_eq!(code, 200);
        let html = String::from_utf8(page)?;
        assert_eq!(html.contains(r#"href="/register""#), enabled);
        assert!(html.contains(r#"href="/login""#));
        let (code, _) = raw(&f, "GET", "/register", None, &[], "").await?;
        assert_eq!(code, if enabled { 200 } else { 403 });
    }
    Ok(())
}

#[tokio::test]
async fn auth_errors_keep_the_username_but_not_the_submitted_passwords() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let origin = format!("{FORM}Origin: http://{}\r\n", f.address);
    let (status, response) = raw(
        &f,
        "POST",
        "/login",
        None,
        b"username=csrfuser&password=incorrect-local-password",
        &origin,
    )
    .await?;
    let response = String::from_utf8(response)?;
    assert_eq!(status, 401);
    assert!(response.contains(r#"value="csrfuser""#));
    assert!(response.contains("The password is incorrect."));
    assert!(!response.contains("incorrect-local-password"));
    assert!(!response.contains("minlength"));

    let (status, response) = raw(
        &f,
        "POST",
        "/register",
        None,
        b"username=localretry&password=local-password-first&confirm_password=local-password-second",
        &origin,
    )
    .await?;
    let response = String::from_utf8(response)?;
    assert_eq!(status, 400);
    assert!(response.contains("The passwords do not match."));
    assert!(response.contains(r#"value="localretry""#));
    assert!(response.contains(r#"id="confirm_password""#));
    assert!(response.contains(r#"minlength="10""#));
    assert!(!response.contains("local-password-first"));
    assert!(!response.contains("local-password-second"));
    Ok(())
}

#[tokio::test]
async fn current_stylesheet_can_be_cached_without_caching_other_revisions() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let (status, page) = f.request("GET", "/home", &[], "").await?;
    assert_eq!(status, 200);
    assert!(page.contains("cache-control: no-store"));
    let (_, stylesheet_link) = page
        .split_once(r#"<link rel="stylesheet" href=""#)
        .context("missing stylesheet link")?;
    let (path, _) = stylesheet_link
        .split_once('"')
        .context("missing stylesheet URL")?;
    assert!(path.starts_with("/assets/rustpost.css?v="));
    assert!(!page.contains("<style>"));

    let (status, identity) = f.request("GET", path, &[], "").await?;
    assert_eq!(status, 200);
    let (headers, css) = identity
        .split_once("\r\n\r\n")
        .context("missing response body")?;
    assert!(headers.contains("content-type: text/css; charset=utf-8"));
    assert!(headers.contains("cache-control: public, max-age=31536000, immutable"));
    assert!(headers.contains("vary: Accept-Encoding"));
    assert_eq!(css, render::CSS);

    let (status, encoded) = raw(&f, "GET", path, None, &[], "Accept-Encoding: gzip\r\n").await?;
    assert_eq!(status, 200);
    let split = encoded
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .context("missing compressed response body")?;
    let headers = std::str::from_utf8(&encoded[..split])?;
    assert!(headers.contains("content-encoding: gzip"));
    assert!(headers.contains("vary: Accept-Encoding"));
    let mut decoded = String::new();
    std::io::Read::read_to_string(
        &mut flate2::read::GzDecoder::new(&encoded[split + 4..]),
        &mut decoded,
    )?;
    assert_eq!(decoded, css);

    let (status, stale) = f
        .request("GET", "/assets/rustpost.css?v=old", &[], "")
        .await?;
    assert_eq!(status, 200);
    assert!(stale.contains("cache-control: no-store"));
    assert!(stale.ends_with(css));
    Ok(())
}

#[tokio::test]
async fn browser_theme_has_a_legacy_default_without_saving_through_profile_settings()
-> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let user_id = f.user_id;
    let (status, light) = f.request("GET", "/home", &[], "").await?;
    assert_eq!(status, 200);
    assert!(light.contains(r#"<html lang="en" data-theme="light">"#));
    let (before_style, _) = light
        .split_once(r#"<link rel="stylesheet""#)
        .context("missing page styles")?;
    assert!(before_style.contains(r#"<script src="/assets/rustpost-boot.js"></script>"#));

    f.state
        .pool
        .call(move |conn| {
            conn.execute("UPDATE users SET theme = 'dark' WHERE id = ?", [user_id])?;
            Ok(())
        })
        .await?;
    let (status, settings) = f.request("GET", "/settings", &[], "").await?;
    assert_eq!(status, 200);
    assert!(settings.contains(r#"<html lang="en" data-theme="dark">"#));
    assert!(settings.contains(r#"<label for="browser-theme">Theme</label>"#));
    assert!(settings.contains(r#"<select id="browser-theme">"#));
    assert!(!settings.contains(r#"name="dark_mode""#));

    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("display_name", "Theme regression account".into()),
        ],
        None,
    );
    assert_eq!(
        f.request("POST", "/settings", &body, MULTIPART).await?.0,
        303
    );
    let (_, after) = f.request("GET", "/home", &[], "").await?;
    assert!(after.contains(r#"<html lang="en" data-theme="dark">"#));
    Ok(())
}

#[tokio::test]
async fn anonymous_post_interactions_commit_once_and_only_notify_mentions() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.accounts.anonymous_mode_enabled = true;
    let f = Fixture::with_settings(settings).await?;
    let pool = &f.state.pool;
    let reader = auth::register_user(pool, &f.state.settings, "reader", PASSWORD, false).await?;
    let origin = format!("{MULTIPART}Origin: http://{}\r\n", f.address);
    let csrf = format!("csrf={}", f.session.csrf_token);
    let image = png()?;
    for (key, media, headers, status) in [
        ("plain", None, "", 303),
        (
            "image",
            Some(image.as_slice()),
            "X-RustPost-Enhance: 1\r\n",
            200,
        ),
    ] {
        let body = multipart(&[("text", key.into()), ("post_key", key.into())], media);
        assert_eq!(
            raw(&f, "POST", "/posts", None, &body, &origin).await?.0,
            303
        );
        let id = social::post_for_request(pool, "anonymous", key)
            .await?
            .context("anonymous post")?;
        let path = format!("/posts/{id}");
        let (_, card) = f.request("GET", &path, &[], "").await?;
        assert!(card.contains(&format!(
            r#"action="{path}/repost" data-enhance="post-action""#
        )));
        assert!(card.contains(&format!(
            r#"class="icon-button quote-fallback" href="{path}/quote""#
        )));
        let quote = format!("{path}/quote");
        let (code, preview) = f.request("GET", &quote, &[], "").await?;
        assert_eq!(code, 200);
        assert!(preview.contains(r#"<span class="quote-author">Anonymous</span>"#));

        let reply = multipart(
            &[
                ("csrf", f.session.csrf_token.clone()),
                ("text", "reply to @reader @reader".into()),
                ("parent_post_id", id.to_string()),
                ("post_key", format!("reply-{key}")),
            ],
            None,
        );
        for _ in 0..2 {
            assert_eq!(f.request("POST", "/posts", &reply, MULTIPART).await?.0, 303);
            assert_eq!(
                f.form(&quote, &format!("{csrf}&text=quote+%40reader"), "")
                    .await?
                    .0,
                303
            );
        }
        for (action, flag) in [("like", "liked"), ("repost", "reposted")] {
            let (code, response) = f.form(&format!("{path}/{action}"), &csrf, headers).await?;
            assert_eq!(code, status);
            if code == 200 {
                assert!(response.contains(&format!(r#""{flag}":true"#)));
            }
        }
        let post = social::history::thread_page(pool, Some(f.user_id), id, None, None)
            .await?
            .context("published thread")?
            .requested;
        assert_eq!(post.user_id, None);
        assert_eq!(post.media.len(), usize::from(media.is_some()));
        assert_eq!(
            (post.reply_count, post.like_count, post.repost_count),
            (1, 1, 2)
        );
    }
    assert_eq!(f.count("posts").await?, 6);
    assert_eq!(f.count("notifications").await?, 4);
    let mentions = social::notifications(pool, reader).await?;
    assert_eq!(mentions.len(), 4);
    assert!(
        mentions
            .iter()
            .all(|n| n.kind == "mention" && n.actor_user_id == Some(f.user_id))
    );
    Ok(())
}

#[tokio::test]
async fn reshares_reject_ineligible_targets_and_notify_account_owners() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let body = multipart(&[("text", "guest".into())], None);
    let origin = format!("{MULTIPART}Origin: http://{}\r\n", f.address);
    assert_eq!(
        raw(&f, "POST", "/posts", None, &body, &origin).await?.0,
        403
    );
    let owner = auth::register_user(pool, settings, "owner", PASSWORD, false).await?;
    let own = social::create_post(pool, settings, Some(f.user_id), "self", None, &[]).await?;
    let other = social::create_post(pool, settings, Some(owner), "other", None, &[]).await?;
    let deleted = social::create_post(pool, settings, Some(owner), "deleted", None, &[]).await?;
    social::delete_post(pool, owner, deleted, false).await?;
    let csrf = format!("csrf={}", f.session.csrf_token);
    let quote = format!("{csrf}&text=hello+%40owner");
    for id in [own, deleted, 999, other] {
        if id == other {
            social::block(pool, owner, f.user_id).await?;
        }
        let path = format!("/posts/{id}");
        let (_, page) = f.request("GET", &path, &[], "").await?;
        assert!(!page.contains(&format!(r#"action="{path}/repost""#)));
        assert!(!page.contains(&format!(r#"href="{path}/quote""#)));
        assert_eq!(
            f.request("GET", &format!("{path}/quote"), &[], "").await?.0,
            404
        );
        assert_eq!(f.form(&format!("{path}/repost"), &csrf, "").await?.0, 400);
        assert_eq!(f.form(&format!("{path}/quote"), &quote, "").await?.0, 400);
        if id != own {
            assert!(social::like(pool, f.user_id, id).await.is_err());
            assert!(
                social::create_post(pool, settings, Some(f.user_id), "reply", Some(id), &[])
                    .await
                    .is_err()
            );
        }
    }
    assert_eq!(f.count("posts").await?, 3);
    assert_eq!(f.count("likes").await?, 0);
    assert_eq!(f.count("reposts").await?, 0);
    assert_eq!(f.count("notifications").await?, 0);
    social::unblock(pool, owner, f.user_id).await?;
    social::mute(pool, f.user_id, owner).await?;
    assert!(
        social::create_quote_post(pool, settings, f.user_id, other, "muted")
            .await
            .is_err()
    );
    social::unmute(pool, f.user_id, owner).await?;
    let path = format!("/posts/{other}");
    assert_eq!(
        f.request("GET", &format!("{path}/quote"), &[], "").await?.0,
        200
    );
    assert_eq!(f.form(&format!("{path}/quote"), &quote, "").await?.0, 303);
    assert_eq!(f.form(&format!("{path}/repost"), &csrf, "").await?.0, 303);
    social::like(pool, f.user_id, other).await?;
    let actor = f.user_id;
    let draft = pool
        .call(move |conn| {
            conn.execute(
                "INSERT INTO drafts(user_id,text,parent_post_id,scheduled_at,status,client_key)
                 VALUES(?,'reply @owner',?,unixepoch()-1,'scheduled','scheduled-reply')",
                params![actor, other],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await?;
    let reply = social::drafts::publish(pool, settings, draft).await?;
    assert!(reply.is_some());
    assert_eq!(social::drafts::publish(pool, settings, draft).await?, reply);
    let notices = social::notifications(pool, owner).await?;
    let kinds: Vec<_> = notices.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["reply", "like", "repost", "quote"]);
    Ok(())
}

#[tokio::test]
async fn committed_post_survives_card_lookup_failures_and_replay() -> anyhow::Result<()> {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let f = Fixture::new(30, 1).await?;
    let bytes = png()?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "published once".into()),
            ("post_key", "card-failure".into()),
        ],
        Some(&bytes),
    );
    let headers = format!("{MULTIPART}X-RustPost-Enhance: 1\r\n");
    for fail_column in ["edited_at", "csrf_token_hash"] {
        // Deny a real thread or form-token read only once presentation starts.
        // Rejected-upload cleanup would then read the media deletion paths.
        let (events, observed) = std::sync::mpsc::channel();
        f.state
            .pool
            .call(move |conn| {
                let mut presenting = false;
                conn.authorizer(Some(move |ctx: AuthContext<'_>| {
                    if let AuthAction::Read {
                        table_name,
                        column_name,
                    } = ctx.action
                    {
                        presenting |= (table_name, column_name) == ("posts", "edited_at");
                        if presenting && column_name == fail_column {
                            let _ = events.send("failed card");
                            return Authorization::Deny;
                        }
                        if presenting && (table_name, column_name) == ("media", "original_path") {
                            let _ = events.send("cleanup");
                        }
                    }
                    Authorization::Allow
                }))?;
                Ok(())
            })
            .await?;
        let (status, response) = f.request("POST", "/posts", &body, &headers).await?;
        f.state
            .pool
            .call(|conn| {
                conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
                Ok(())
            })
            .await?;
        assert_eq!(status, 200);
        assert_eq!(observed.try_iter().collect::<Vec<_>>(), ["failed card"]);
        let (_, json) = response.split_once("\r\n\r\n").context("JSON body")?;
        let saved: serde_json::Value = serde_json::from_str(json)?;
        assert_eq!(saved["kind"], "post-created");
        assert_eq!(saved["post_id"], 1);
        assert_eq!(saved["redirect"], "/posts/1");
        assert_eq!(saved["html"], "");
        assert!(!json.contains("try again"));
        let (code, page) = f.request("GET", "/posts/1", &[], "").await?;
        assert_eq!(code, 200);
        assert!(page.contains("published once"));
        assert_eq!(f.quota().await?, 1);
        for table in ["posts", "post_requests", "media", "post_media"] {
            assert_eq!(f.count(table).await?, 1, "{table}");
        }
        let files = f.files()?;
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(&files[0])?, bytes);
    }
    // A retry must not synthesize a card from submitted text if access is gone.
    social::delete_post(&f.state.pool, f.user_id, 1, false).await?;
    let (status, replay) = f.request("POST", "/posts", &body, &headers).await?;
    assert_eq!(status, 200);
    assert!(replay.contains(r#""html":"""#));
    assert!(!replay.contains("published once"));
    assert_eq!(f.count("posts").await?, 1);
    Ok(())
}

#[tokio::test]
async fn reply_rollback_and_lost_response_keep_request_key_semantics() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let owner = auth::register_user(pool, settings, "parent", PASSWORD, false).await?;
    let parent = social::create_post(pool, settings, Some(owner), "parent", None, &[]).await?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "reply once".into()),
            ("parent_post_id", parent.to_string()),
            ("post_key", "lost-reply".into()),
        ],
        Some(&png()?),
    );
    let headers = format!("{MULTIPART}X-RustPost-Enhance: 1\r\n");
    pool.call(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER reject_request BEFORE INSERT ON post_requests
            BEGIN SELECT RAISE(ABORT, 'fixture rollback'); END;",
        )?;
        Ok(())
    })
    .await?;
    let (status, rejected) = f.request("POST", "/posts", &body, &headers).await?;
    assert_eq!(status, 500);
    assert!(!rejected.contains("fixture rollback"));
    assert!(!rejected.contains("post-created"));
    assert_eq!(f.count("posts").await?, 1);
    for table in [
        "post_requests",
        "notifications",
        "rate_limit_events",
        "media",
    ] {
        assert_eq!(f.count(table).await?, 0, "{table}");
    }
    assert_eq!(f.files()?, Vec::<std::path::PathBuf>::new());
    pool.call(|conn| {
        conn.execute_batch("DROP TRIGGER reject_request")?;
        Ok(())
    })
    .await?;

    // Disconnect after the response starts, before receiving any JSON.
    let mut socket = tokio::net::TcpStream::connect(f.address).await?;
    let head = format!(
        "POST /posts HTTP/1.0\r\nHost: {}\r\nCookie: rustpost_session={}\r\nContent-Length: {}\r\n{headers}\r\n",
        f.address,
        f.session.token,
        body.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(&body).await?;
    tokio::time::timeout(std::time::Duration::from_secs(20), socket.read_u8()).await??;
    drop(socket);
    let id = social::post_for_request(pool, &user_actor(f.user_id), "lost-reply")
        .await?
        .context("saved reply")?;
    let (status, replay) = f.request("POST", "/posts", &body, &headers).await?;
    assert_eq!(status, 200);
    assert!(replay.contains(&format!(r#""parent_post_id":{parent}"#)));
    assert!(replay.contains("reply once"));
    let (status, native) = f.request("POST", "/posts", &body, MULTIPART).await?;
    assert_eq!(status, 303);
    assert!(native.contains(&format!("location: /posts/{id}")));
    assert_eq!(f.count("posts").await?, 2);
    for table in [
        "post_requests",
        "notifications",
        "rate_limit_events",
        "media",
        "post_media",
    ] {
        assert_eq!(f.count(table).await?, 1, "{table}");
    }
    quota_refusal_keeps_the_request_key().await
}

/// The first copy of a file can use the quota that its own retry needs.
async fn quota_refusal_keeps_the_request_key() -> anyhow::Result<()> {
    let image = png()?;
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.storage.max_user_upload_bytes = 100;
    let f = Fixture::with_settings(settings).await?;
    let fields = |key: &str| {
        vec![
            ("csrf", f.session.csrf_token.clone()),
            ("text", "publish once".to_owned()),
            ("post_key", key.to_owned()),
        ]
    };
    let body = multipart(&fields("quota-retry"), Some(&image));
    let enhanced = format!("{MULTIPART}X-RustPost-Enhance: 1\r\n");
    assert_eq!(f.request("POST", "/posts", &body, MULTIPART).await?.0, 303);
    let files = f.files()?;
    let (status, native) = f.request("POST", "/posts", &body, MULTIPART).await?;
    assert_eq!(status, 303, "{native}");
    assert!(native.contains("location: /posts/1\r\n"), "{native}");
    let (status, replay) = f.request("POST", "/posts", &body, &enhanced).await?;
    assert_eq!(status, 200, "{replay}");
    assert!(replay.contains(r#""post_id":1"#));

    // The committed post must not be revealed to a forged retry.
    let forged = multipart(
        &[
            ("csrf", "forged".into()),
            ("post_key", "quota-retry".into()),
        ],
        Some(&image),
    );
    assert_eq!(
        f.request("POST", "/posts", &forged, MULTIPART).await?.0,
        403
    );

    // An uncommitted request keeps its key, and correcting it commits once.
    let refused = multipart(&fields("quota-new"), Some(&image));
    let (status, page) = f.request("POST", "/posts", &refused, MULTIPART).await?;
    assert_eq!(status, 400, "{page}");
    assert!(page.contains("your upload quota is reached"));
    assert_eq!(hidden_value(&page, "post_key")?, "quota-new");
    let (_, page) = f
        .request(
            "POST",
            "/posts",
            &multipart(&fields("\"><b>"), None),
            MULTIPART,
        )
        .await?;
    assert!(uuid::Uuid::parse_str(&hidden_value(&page, "post_key")?).is_ok());

    for table in ["posts", "post_requests", "rate_limit_events", "post_media"] {
        assert_eq!(f.count(table).await?, 1, "{table}");
    }
    let corrected = multipart(&fields("quota-new"), None);
    for _ in 0..2 {
        assert_eq!(
            f.request("POST", "/posts", &corrected, MULTIPART).await?.0,
            303
        );
    }
    for table in ["posts", "post_requests", "rate_limit_events"] {
        assert_eq!(f.count(table).await?, 2, "{table}");
    }
    assert_eq!(f.count("post_media").await?, 1);
    for _ in 0..200 {
        if f.count("media").await? == 1 && f.files()? == files {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(f.count("media").await?, 1);
    assert_eq!(f.files()?, files);
    assert_eq!(std::fs::read(&files[0])?, image);

    // Saving a new draft follows the same rule.
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.storage.max_user_upload_bytes = 100;
    let f = Fixture::with_settings(settings).await?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "save once".into()),
            ("post_key", "quota-draft".into()),
            ("intent", "draft".into()),
        ],
        Some(&image),
    );
    for _ in 0..2 {
        let (status, saved) = f.request("POST", "/posts", &body, MULTIPART).await?;
        assert_eq!(status, 303, "{saved}");
        assert!(saved.contains("location: /drafts/1\r\n"), "{saved}");
    }
    assert_eq!(f.count("drafts").await?, 1);
    assert_eq!(f.count("draft_media").await?, 1);
    Ok(())
}

#[tokio::test]
async fn invalid_description_indices_reject_an_already_staged_post() -> anyhow::Result<()> {
    let f = Fixture::new(30, 5).await?;
    let initial = f.files()?;
    for field in [
        "alt_é",
        "alt_18446744073709551616",
        "existing_alt_9223372036854775808",
    ] {
        let (body, headers) = super::multipart(&[
            ("csrf", None, f.session.csrf_token.as_bytes()),
            ("media", Some("test.png"), &png()?),
            (field, None, b"caption"),
        ]);
        let (status, _) = f.request("POST", "/posts", &body, headers).await?;
        assert_eq!(status, 400, "{field}");
        assert_eq!(f.files()?, initial);
        assert_eq!(f.count("media").await?, 0);
        assert_eq!(f.count("posts").await?, 0);
        assert_eq!(f.quota().await?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn multipart_retries_preserve_committed_media_and_do_not_charge_again() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 1).await?;
    let bytes = png()?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "retry-safe content".into()),
            ("post_key", "same-network-request".into()),
            ("alt_0", "Accessible caption".into()),
        ],
        Some(&bytes),
    );
    let headers = format!("{MULTIPART}Accept: application/json\r\nX-RustPost-Enhance: 1\r\n");
    let first = f.request("POST", "/posts", &body, &headers).await?;
    assert_eq!(first.0, 200, "{}", first.1);
    let second = f.request("POST", "/posts", &body, &headers).await?;
    assert_eq!(second.0, 200, "{}", second.1);
    assert_eq!(f.quota().await?, 1);
    f.state
        .pool
        .call(|conn| {
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM posts", [], |r| r.get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM media", [], |r| r.get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                conn.query_row("SELECT alt_text FROM media", [], |r| r.get::<_, String>(0))?,
                "Accessible caption"
            );
            Ok(())
        })
        .await?;
    let (_, page) = f.request("GET", "/posts/1", &[], "").await?;
    assert!(page.contains("Accessible caption"));
    assert_eq!(
        std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
        1
    );
    Ok(())
}

async fn private_upload(
    f: &Fixture,
    method: &str,
    path: &str,
    token: Option<&str>,
    headers: &str,
    expected: u16,
) -> anyhow::Result<String> {
    let (status, response) = raw(f, method, path, token, &[], headers).await?;
    assert_eq!(status, expected, "{method} {path}");
    let response = String::from_utf8_lossy(&response);
    let (head, _) = response.split_once("\r\n\r\n").context("missing headers")?;
    assert_eq!(
        head.lines()
            .filter_map(|line| line.strip_prefix("cache-control: "))
            .collect::<Vec<_>>(),
        ["private, no-store"],
        "{method} {path}"
    );
    Ok(head.to_owned())
}

async fn public_upload(f: &Fixture, path: &str, token: Option<&str>) -> anyhow::Result<()> {
    let (status, response) = raw(f, "GET", path, token, &[], "").await?;
    assert_eq!(status, 200, "{path}");
    let response = String::from_utf8_lossy(&response);
    let (head, _) = response.split_once("\r\n\r\n").context("missing headers")?;
    assert!(!head.contains("cache-control:"), "{head}");
    Ok(())
}

#[tokio::test]
async fn upload_cache_policy_follows_the_exact_authorized_representation() -> anyhow::Result<()> {
    const IMAGE: &str = "/uploads/images/aa.webp";
    const THUMB: &str = "/uploads/thumbs/aa.webp";
    const VIDEO: &str = "/uploads/videos/bb.webm";
    const DOCUMENT: &str = "/uploads/originals/cc.md";
    const READER: &str = "/uploads/read/cc.md";
    let f = Fixture::new(30, 10).await?;
    let pool = &f.state.pool;
    let viewer = auth::register_user(pool, &f.state.settings, "viewer", PASSWORD, false).await?;
    let viewer = auth::create_session(pool, viewer).await?;
    let owner = Some(f.session.token.as_str());
    let other = Some(viewer.token.as_str());
    let draft = attachment_draft(&f, "cache").await?;
    let original = draft.media[0].public_path.as_str();
    let id = draft.media[0].id;
    let user = f.user_id;
    for path in [IMAGE, THUMB, VIDEO, DOCUMENT] {
        std::fs::write(
            f.state.paths.data_dir.join(path.trim_start_matches('/')),
            "# Sample",
        )?;
    }
    pool.call(move |conn| {
        conn.execute(
            "UPDATE media SET original_public_path=public_path,public_path=?,thumbnail_public_path=? WHERE id=?",
            params![IMAGE, THUMB, id],
        )?;
        conn.execute(
            "INSERT INTO media(owner_user_id,original_filename,stored_path,public_path,mime_type,media_kind,byte_len)
             VALUES (?1,'bb.webm','bb.webm',?2,'video/webm','video',8),
                    (?1,'cc.md','cc.md',?3,'text/markdown','document',8)",
            params![user, VIDEO, DOCUMENT],
        )?;
        Ok(())
    }).await?;

    for path in [original, IMAGE, THUMB, VIDEO, DOCUMENT, READER] {
        let head = private_upload(&f, "GET", path, owner, "", 200).await?;
        if path == READER {
            assert!(
                head.contains(
                    "content-security-policy: sandbox allow-downloads; default-src 'none'"
                )
            );
            assert!(head.contains("x-frame-options: DENY"));
            assert!(head.contains("referrer-policy: no-referrer"));
            assert!(head.contains("x-content-type-options: nosniff"));
        } else if path == DOCUMENT {
            assert!(head.contains("content-disposition: attachment"));
            assert!(head.contains("content-type: application/octet-stream"));
            assert!(head.contains("content-security-policy: default-src 'none'; sandbox"));
        }
        for token in [other, None] {
            private_upload(&f, "GET", path, token, "", 404).await?;
        }
    }
    private_upload(&f, "HEAD", THUMB, owner, "", 200).await?;
    let range = "Range: bytes=1-3\r\n";
    for path in [VIDEO, DOCUMENT] {
        let head = private_upload(&f, "GET", path, owner, range, 206).await?;
        assert!(head.contains("content-range: bytes 1-3/8"));
    }
    private_upload(&f, "GET", VIDEO, other, range, 404).await?;
    let conditional = "If-Modified-Since: Thu, 31 Dec 2099 23:59:59 GMT\r\n";
    private_upload(&f, "GET", IMAGE, owner, conditional, 304).await?;

    // Another row shares only the converted image with a public post.
    pool.call(move |conn| {
        conn.execute("INSERT INTO posts(user_id,text) VALUES(?,'shared')", [user])?;
        let post = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len)
             VALUES ('aa.webp','aa.webp',?,'image/webp','image',8)",
            [IMAGE],
        )?;
        conn.execute(
            "INSERT INTO post_media(post_id,media_id,position) VALUES(?,?,0)",
            [post, conn.last_insert_rowid()],
        )?;
        Ok(())
    }).await?;
    for token in [owner, other, None] {
        public_upload(&f, IMAGE, token).await?;
    }
    private_upload(&f, "GET", THUMB, owner, "", 200).await?;
    private_upload(&f, "GET", THUMB, None, "", 404).await?;
    // Fail the lookup in this disposable database without racing the previous
    // request's shared snapshot lease.
    pool.call(|conn| {
        conn.execute("ALTER TABLE media RENAME TO unavailable_media", [])?;
        Ok(())
    })
    .await?;
    private_upload(&f, "GET", IMAGE, None, "", 503).await?;
    Ok(())
}

#[tokio::test]
async fn drafts_are_private_even_through_encoded_media_urls_and_publish_normally()
-> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let bytes = png()?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "private saved draft".into()),
            ("post_key", "draft-request".into()),
            ("intent", "draft".into()),
            ("alt_0", "Private caption".into()),
        ],
        Some(&bytes),
    );
    let result = f.request("POST", "/posts", &body, MULTIPART).await?;
    assert_eq!(result.0, 303, "{}", result.1);
    let draft = social::drafts::list(&f.state.pool, f.user_id)
        .await?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
    let file = &draft.media[0];
    private_upload(&f, "GET", &file.public_path, None, "", 404).await?;
    let encoded = file.public_path.replace("/originals/", "/%6friginals/");
    assert_eq!(raw(&f, "GET", &encoded, None, &[], "").await?.0, 404);
    private_upload(
        &f,
        "GET",
        &file.public_path,
        Some(&f.session.token),
        "",
        200,
    )
    .await?;
    assert_eq!(raw(&f, "GET", "/drafts", None, &[], "").await?.0, 401);
    let attacker_body = multipart(
        &[
            ("csrf", "forged".into()),
            ("text", "forged changes".into()),
            ("revision", draft.revision.to_string()),
            ("intent", "publish".into()),
        ],
        Some(&bytes),
    );
    assert_eq!(
        f.request(
            "POST",
            &format!("/drafts/{}", draft.id),
            &attacker_body,
            MULTIPART
        )
        .await?
        .0,
        403
    );
    let alt_name = format!("existing_alt_{}", file.id);
    let publish = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", draft.text.clone()),
            ("revision", draft.revision.to_string()),
            ("intent", "publish".into()),
            ("retain_media", file.id.to_string()),
            (&alt_name, "Published caption".into()),
        ],
        None,
    );
    let result = f
        .request(
            "POST",
            &format!("/drafts/{}", draft.id),
            &publish,
            MULTIPART,
        )
        .await?;
    assert_eq!(result.0, 303, "{}", result.1);
    public_upload(&f, &file.public_path, None).await?;
    assert!(
        social::drafts::list(&f.state.pool, f.user_id)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn poll_forms_accept_multiple_choices_and_enforce_csrf_and_close_time() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    let post = social::create_post_with_options(
        &f.state.pool,
        &f.state.settings,
        Some(f.user_id),
        "HTTP poll",
        None,
        &[],
        social::PostOptions {
            poll: social::polls::PollSpec::parse("A\nB\nC", true, None)?,
            ..Default::default()
        },
    )
    .await?;
    let view = social::history::thread_page(&f.state.pool, Some(f.user_id), post, None, None)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing post"))?
        .requested;
    let choices = view
        .poll
        .ok_or_else(|| anyhow::anyhow!("missing poll"))?
        .choices;
    let vote = format!(
        "csrf={}&choice={}&choice={}",
        f.session.csrf_token, choices[0].id, choices[1].id
    );
    let path = format!("/polls/{post}/vote");
    for invalid in [
        format!("choice={}", choices[0].id),
        format!("{vote}&csrf={}", f.session.csrf_token),
    ] {
        assert_eq!(f.form(&path, &invalid, "").await?.0, 403);
    }
    assert_eq!(f.count("poll_votes").await?, 0);
    let first = f.form(&path, &vote, "").await?;
    assert_eq!(first.0, 303, "{}", first.1);
    assert_eq!(f.form(&path, &vote, "").await?.0, 303);
    assert_eq!(
        f.form(&path, &format!("csrf=forged&choice={}", choices[2].id), "")
            .await?
            .0,
        403
    );
    f.state
        .pool
        .call(|conn| {
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM poll_votes", [], |r| r
                    .get::<_, i64>(0))?,
                2
            );
            Ok(())
        })
        .await?;
    let (_, page) = f.request("GET", &format!("/posts/{post}"), &[], "").await?;
    assert!(page.contains("operator can access vote records"));
    assert_eq!(
        f.form(
            &format!("/polls/{post}/close"),
            &format!("csrf={}", f.session.csrf_token),
            ""
        )
        .await?
        .0,
        303
    );
    assert_eq!(f.form(&path, &vote, "").await?.0, 400);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn missing_ffmpeg_encoders_keep_originals_and_prevent_retries() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    let program = dir.path().join("ffmpeg");
    std::fs::write(
        &program,
        r#"#!/bin/sh
case "$1 $2" in
  '-version ') echo 'ffmpeg fixture';;
  '-hide_banner -encoders') echo 'Encoders:
 V..... libwebp_anim
 V..... libvpx-vp9
 A..... opus';;
  '-hide_banner -muxers') echo 'File formats:
 E webp
 E webm';;
  *) touch "$0.called"; exit 1;;
esac
"#,
    )?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
    let mut settings = Settings::default();
    settings.media.ffmpeg_path = program.to_string_lossy().into_owned();
    let status = crate::ffmpeg::probe(&settings.media).await;
    let f = Fixture::configured(settings, status).await?;
    let token = f.session.csrf_token.as_bytes();
    let video = b"\0\0\0\x14ftypisom\0\0\0\0isom";
    let (body, headers) = super::multipart(&[
        ("csrf", None, token),
        ("text", None, b"original video"),
        ("media", Some("clip.mp4"), video),
    ]);
    assert_eq!(f.request("POST", "/posts", &body, headers).await?.0, 303);
    let picture = png()?;
    let (body, headers) = super::multipart(&[
        ("csrf", None, token),
        ("display_name", None, b"Avatar"),
        ("profile_picture", Some("avatar.png"), &picture),
    ]);
    assert_eq!(f.request("POST", "/settings", &body, headers).await?.0, 303);
    assert_eq!(f.count("media_work").await?, 0);
    assert_eq!(f.count("media_jobs").await?, 0);
    let user = f.user_id;
    let id = f
        .state
        .pool
        .call(move |conn| {
            conn.execute("UPDATE users SET is_admin=1 WHERE id=?", [user])?;
            for (kind, bytes) in [("video", video.as_slice()), ("image", picture.as_slice())] {
                let path: String = conn.query_row(
                    "SELECT stored_path FROM media WHERE media_kind=? AND conversion_state='original'
                     AND stored_path=original_path AND thumbnail_path IS NULL",
                    [kind],
                    |r| r.get(0),
                )?;
                assert_eq!(std::fs::read(path)?, bytes);
            }
            // A failed job left by a previous installation must not be requeued.
            let id: i64 =
                conn.query_row("SELECT id FROM media WHERE media_kind='video'", [], |r| {
                    r.get(0)
                })?;
            conn.execute(
                "INSERT INTO media_work(media_id,status,attempts) VALUES(?,'failed',3)",
                [id],
            )?;
            Ok(id)
        })
        .await?;
    let (code, health) = f.request("GET", "/admin/health", &[], "").await?;
    assert_eq!(code, 200);
    assert!(health.contains("Missing libwebp, libopus."));
    assert!(health.contains("WebM video (VP9 + Opus)"));
    let (code, page) = f.request("GET", "/media/processing", &[], "").await?;
    assert_eq!(code, 200);
    assert!(page.contains("Original videos are retained, including silent videos"));
    assert!(!page.contains("Retry conversion"));
    let fields = format!("csrf={}", f.session.csrf_token);
    assert_eq!(
        f.form(&format!("/media/{id}/retry"), &fields, "").await?.0,
        400
    );
    let state = &f.state;
    assert!(
        !media::jobs::process_next(&state.pool, &state.settings, &state.paths, &state.ffmpeg)
            .await?
    );
    assert!(!program.with_extension("called").exists());
    Ok(())
}

#[tokio::test]
async fn bounded_media_queue_rejects_cleanly_and_releases_upload_reservation() -> anyhow::Result<()>
{
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    let f = Fixture::configured(
        settings,
        FfmpegStatus {
            available: true,
            version: "fixture".into(),
            supports_webp: true,
            supports_vp9: true,
            error: None,
        },
    )
    .await?;
    f.state.pool.call(|conn| {
        for _ in 0..media::jobs::QUEUE_LIMIT {
            conn.execute("INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len,conversion_state) VALUES('queued','/unused','/uploads/originals/unused','image/png','image',0,'queued')",[])?;
            conn.execute("INSERT INTO media_work(media_id,status) VALUES(?,'queued')",[conn.last_insert_rowid()])?;
        }Ok(())
    }).await?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "queue full".into()),
            ("post_key", "queue-full".into()),
        ],
        Some(&png()?),
    );
    let result = f.request("POST", "/posts", &body, MULTIPART).await?;
    assert_eq!(result.0, 503, "{}", result.1);
    assert!(result.1.contains("The server is busy"));
    for _ in 0..100 {
        let reserved = f
            .state
            .pool
            .call(|conn| {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM storage_reservations", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                )
            })
            .await?;
        if reserved == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    f.state
        .pool
        .call(|conn| {
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM media", [], |r| r.get::<_, i64>(0))?,
                media::jobs::QUEUE_LIMIT
            );
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM storage_reservations", [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM posts", [], |r| r.get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .await?;
    assert_eq!(
        std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
        0
    );
    Ok(())
}

#[tokio::test]
async fn health_liveness_survives_snapshot_pause_and_readiness_reports_busy() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    assert_eq!(raw(&f, "GET", "/health/live", None, &[], "").await?.0, 200);
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 200);
    let snapshot = crate::runtime::snapshot_lease(&f.state.paths, true)?;
    let live = raw(&f, "GET", "/health/live", None, &[], "").await?;
    assert_eq!(live.0, 200);
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 503);
    drop(snapshot);
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 200);
    assert!(
        !String::from_utf8_lossy(&live.1)
            .contains(&f.state.paths.data_dir.to_string_lossy().to_string())
    );
    Ok(())
}

#[tokio::test]
async fn following_switch_and_deep_thread_pages_work_through_router() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let owner = f.user_id;
    let deep=f.state.pool.call(move |conn| {
        conn.execute("INSERT INTO users(username,normalized_username,password_hash) VALUES('friend','friend','unused')",[])?;let friend=conn.last_insert_rowid();
        conn.execute("INSERT INTO users(username,normalized_username,password_hash) VALUES('stranger','stranger','unused')",[])?;let stranger=conn.last_insert_rowid();
        conn.execute("INSERT INTO follows(follower_id,followed_id) VALUES(?,?)",params![owner,friend])?;
        for (user,text) in [(owner,"own feed item"),(friend,"friend feed item"),(stranger,"stranger feed item")] {conn.execute("INSERT INTO posts(user_id,text) VALUES(?,?)",params![user,text])?;}
        for _ in 0..225 {conn.execute("INSERT INTO posts(user_id,text,parent_post_id,root_post_id) VALUES(?,'deep reply',1,1)",[owner])?;}
        Ok(conn.last_insert_rowid())
    }).await?;
    let (status, all) = f.request("GET", "/home?feed=everyone", &[], "").await?;
    assert_eq!(status, 200);
    assert!(all.contains("stranger feed item"));
    assert!(all.contains(r#"data-card-href="/posts/1""#));
    assert!(all.contains(r#"action="/posts/1/like""#));
    assert!(all.contains(r#"action="/posts/1/pin""#));
    let (status, following) = f.request("GET", "/home?feed=following", &[], "").await?;
    assert_eq!(status, 200);
    assert!(following.contains("own feed item"));
    assert!(following.contains("friend feed item"));
    assert!(!following.contains("stranger feed item"));
    let (status, page) = f.request("GET", &format!("/posts/{deep}"), &[], "").await?;
    assert_eq!(status, 200);
    assert!(page.contains("Earlier replies"));
    assert!(page.contains("deep reply"));
    assert!(page.contains(&format!(r#"action="/posts/{deep}/like""#)));
    assert!(page.contains(&format!(r#"action="/posts/{deep}/pin""#)));
    assert!(!page.contains(&format!(r#"data-card-href="/posts/{deep}""#)));
    Ok(())
}

#[tokio::test]
async fn composer_offers_sensitive_media_without_scripts() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let (_, page) = f.request("GET", "/home", &[], "").await?;
    assert!(page.contains("data-composer-media-selection>"));
    assert!(page.contains(r#"name="nsfw" type="checkbox" value="true" data-composer-nsfw>"#));
    assert!(!page.contains("data-alt-reminder"));
    // Browsers use the first submit button in the form for the Enter key.
    let form = page
        .split_once(r#"data-enhance="post-create""#)
        .map(|(_, form)| form)
        .ok_or_else(|| anyhow::anyhow!("no composer"))?;
    let publish = form.find(r#"type="submit" name="intent" value="publish""#);
    assert!(publish.is_some());
    assert_eq!(form.find(r#"type="submit""#), publish);
    assert!(publish < form.find(r#"<details class="composer-more"><summary"#));
    assert!(form.contains("<details><summary>Schedule</summary>"));
    assert!(form.contains("<details><summary>Add a poll</summary>"));
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "Sensitive".into()),
            ("post_key", "sensitive-image".into()),
            ("nsfw", "true".into()),
        ],
        Some(&png()?),
    );
    assert_eq!(f.request("POST", "/posts", &body, MULTIPART).await?.0, 303);
    assert!(
        f.state
            .pool
            .call(|conn| Ok(
                conn.query_row("SELECT is_nsfw FROM media", [], |r| r.get::<_, bool>(0))?
            ))
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn admin_confirmation_finalizes_an_authors_pending_delete() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let author = f.state.pool.call(|conn| {
        conn.execute("INSERT INTO users(username,normalized_username,password_hash) VALUES('writer','writer','unused')", [])?;
        let author = conn.last_insert_rowid();
        conn.execute("INSERT INTO posts(user_id,text) VALUES(?,'pending')", [author])?;
        Ok(author)
    }).await?;
    let path = "/posts/1/delete";
    let fields = format!("csrf={}&return_to=%2Fhome", f.session.csrf_token);
    assert_eq!(f.form(path, &fields, "").await?.0, 403);
    f.grant_admin().await?;
    assert_eq!(f.request("GET", path, &[], "").await?.0, 200);
    assert!(social::recovery::delete(&f.state.pool, author, 1, false, 30).await?);
    assert_eq!(f.form(path, &fields, "").await?.0, 303);
    assert_eq!(f.count("recoverable_deletions").await?, 0);
    assert!(
        social::recovery::restore(&f.state.pool, author, 1)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn overlapping_delete_submissions_keep_the_attachment_for_undo() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let bytes = png()?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "overlapping requests".into()),
            ("post_key", "double-delete".into()),
            ("alt_0", "Original description".into()),
        ],
        Some(&bytes),
    );
    assert_eq!(f.request("POST", "/posts", &body, MULTIPART).await?.0, 303);
    let original = f
        .state
        .pool
        .call(|conn| {
            Ok(conn.query_row("SELECT public_path FROM media", [], |r| {
                r.get::<_, String>(0)
            })?)
        })
        .await?;
    // Both requests must see a live post before either write can proceed.
    f.state
        .delete_preview_barrier
        .get_or_init(|| tokio::sync::Barrier::new(2));
    let fields = format!("csrf={}&return_to=%2Fhome", f.session.csrf_token);
    let (first, second) = tokio::try_join!(
        f.form("/posts/1/delete", &fields, ""),
        f.form("/posts/1/delete", &fields, ""),
    )?;
    assert_eq!((first.0, second.0), (303, 303));
    let redirects = [first.1, second.1];
    assert!(
        redirects
            .iter()
            .any(|r| r.contains("location: /settings/deleted-posts\r\n"))
    );
    assert!(redirects.iter().any(|r| r.contains("location: /home\r\n")));
    assert_eq!(f.count("recoverable_deletions").await?, 1);
    assert_eq!(f.count("post_media").await?, 1);
    let csrf = format!("csrf={}", f.session.csrf_token);
    assert_eq!(f.form("/posts/1/restore", &csrf, "").await?.0, 303);
    let (status, page) = f.request("GET", "/posts/1", &[], "").await?;
    assert_eq!(status, 200);
    assert!(page.contains("Original description"));
    let (status, response) = raw(&f, "GET", &original, None, &[], "").await?;
    assert_eq!(status, 200);
    assert!(response.ends_with(&bytes));
    Ok(())
}

#[tokio::test]
async fn undo_is_owner_bound_and_retained_media_is_not_public_while_deleted() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "undo through HTTP".into()),
            ("post_key", "undo-http".into()),
        ],
        Some(&png()?),
    );
    assert_eq!(f.request("POST", "/posts", &body, MULTIPART).await?.0, 303);
    let file = f
        .state
        .pool
        .call(|conn| {
            Ok(conn.query_row("SELECT public_path FROM media", [], |r| {
                r.get::<_, String>(0)
            })?)
        })
        .await?;
    let delete_fields = format!("csrf={}&return_to=%2Fhome", f.session.csrf_token);
    let deleted = f.form("/posts/1/delete", &delete_fields, "").await?;
    assert_eq!(deleted.0, 303);
    assert!(deleted.1.contains("/settings/deleted-posts"));
    let owner = Some(f.session.token.as_str());
    private_upload(&f, "GET", &file, None, "", 404).await?;
    private_upload(&f, "GET", &file, owner, "", 200).await?;
    assert_eq!(f.form("/posts/1/restore", "csrf=forged", "").await?.0, 403);
    assert_eq!(
        f.form(
            "/posts/1/restore",
            &format!("csrf={}", f.session.csrf_token),
            ""
        )
        .await?
        .0,
        303
    );
    public_upload(&f, &file, None).await?;
    assert_eq!(f.form("/posts/1/delete", &delete_fields, "").await?.0, 303);
    f.state
        .pool
        .call(|conn| {
            conn.execute(
                "UPDATE recoverable_deletions SET expires_at=unixepoch()-1",
                [],
            )?;
            Ok(())
        })
        .await?;
    private_upload(&f, "GET", &file, owner, "", 404).await?;
    Ok(())
}

async fn attachment_draft(f: &Fixture, key: &str) -> anyhow::Result<social::drafts::Draft> {
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("post_key", key.to_owned()),
            ("text", key.to_owned()),
            ("intent", "draft".into()),
            ("alt_0", "Original caption".into()),
        ],
        Some(&png()?),
    );
    let response = f.request("POST", "/posts", &body, MULTIPART).await?;
    assert_eq!(response.0, 303, "{}", response.1);
    social::drafts::list(&f.state.pool, f.user_id)
        .await?
        .into_iter()
        .find(|draft| draft.text == key)
        .ok_or_else(|| anyhow::anyhow!("draft not found"))
}

#[tokio::test]
async fn unchecked_draft_attachments_can_be_saved_scheduled_or_published() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    for intent in ["draft", "schedule", "publish"] {
        let draft = attachment_draft(&f, intent).await?;
        let removed = &draft.media[0];
        let field = format!("existing_alt_{}", removed.id);
        let body = multipart(
            &[
                ("csrf", f.session.csrf_token.clone()),
                ("text", format!("Removed attachment: {intent}")),
                ("revision", draft.revision.to_string()),
                ("intent", intent.into()),
                (
                    "scheduled_at",
                    (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
                ),
                (
                    &field,
                    "The native form still submits this unchecked attachment's description".into(),
                ),
            ],
            None,
        );
        let result = f
            .request("POST", &format!("/drafts/{}", draft.id), &body, MULTIPART)
            .await?;
        assert_eq!(result.0, 303, "{intent}: {}", result.1);
        assert_eq!(f.count("media").await?, 0);
        assert_eq!(
            std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
            0
        );
        assert_eq!(
            raw(
                &f,
                "GET",
                &removed.public_path,
                Some(&f.session.token),
                &[],
                ""
            )
            .await?
            .0,
            404
        );
        if intent != "publish" {
            let current = social::drafts::list(&f.state.pool, f.user_id)
                .await?
                .into_iter()
                .find(|item| item.id == draft.id)
                .ok_or_else(|| anyhow::anyhow!("missing edited draft"))?;
            assert!(current.media.is_empty());
            assert_eq!(
                current.status,
                if intent == "schedule" {
                    "scheduled"
                } else {
                    "draft"
                }
            );
        }
    }
    assert_eq!(f.count("posts").await?, 1);
    Ok(())
}

#[tokio::test]
async fn replacing_draft_media_preserves_shared_bytes_and_rejects_stale_or_foreign_fields()
-> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let draft = attachment_draft(&f, "replacement").await?;
    let original = &draft.media[0];
    let description = format!("existing_alt_{}", original.id);
    let fields = [
        ("csrf", f.session.csrf_token.clone()),
        ("text", draft.text.clone()),
        ("revision", draft.revision.to_string()),
        ("intent", "draft".into()),
        (&description, "Removed caption".into()),
        ("alt_0", "Replacement caption".into()),
    ];
    let response = f
        .request(
            "POST",
            &format!("/drafts/{}", draft.id),
            &multipart(&fields, Some(&png()?)),
            MULTIPART,
        )
        .await?;
    assert_eq!(response.0, 303, "{}", response.1);
    let current = social::drafts::list(&f.state.pool, f.user_id)
        .await?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
    assert_eq!(current.media.len(), 1);
    assert_ne!(current.media[0].id, original.id);
    assert_eq!(current.media[0].alt_text, "Replacement caption");
    assert_eq!(current.media[0].public_path, original.public_path);
    assert_eq!(
        raw(
            &f,
            "GET",
            &current.media[0].public_path,
            Some(&f.session.token),
            &[],
            ""
        )
        .await?
        .0,
        200
    );
    // A stale editor must not detach the replacement or publish its newly uploaded bytes.
    let response = f
        .request(
            "POST",
            &format!("/drafts/{}", draft.id),
            &multipart(&fields, Some(&png()?)),
            MULTIPART,
        )
        .await?;
    assert_eq!(response.0, 400);
    let replacement = current.media[0].id;
    let retained_description = format!("existing_alt_{replacement}");
    let forged = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", draft.text),
            ("revision", current.revision.to_string()),
            ("intent", "draft".into()),
            ("retain_media", replacement.to_string()),
            (&retained_description, "Keep caption".into()),
            (
                "existing_alt_9223372036854775807",
                "Foreign description".into(),
            ),
        ],
        Some(&png()?),
    );
    assert_eq!(
        f.request("POST", &format!("/drafts/{}", draft.id), &forged, MULTIPART)
            .await?
            .0,
        400
    );
    // Both rejected edits leave the committed draft, description and shared file intact.
    let remaining = social::drafts::list(&f.state.pool, f.user_id)
        .await?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
    assert_eq!(remaining.revision, current.revision);
    assert_eq!(remaining.media[0].alt_text, "Replacement caption");
    for _ in 0..50 {
        if f.count("media").await? == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(f.count("media").await?, 1);
    assert_eq!(
        std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
        1
    );
    delete_attachment_draft(&f, &remaining).await
}

#[tokio::test]
async fn concurrent_multipart_uploads_share_logical_quota_and_clean_the_rejected_file()
-> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.storage.max_upload_bytes = 100;
    settings.storage.max_user_upload_bytes = 100;
    let f = Fixture::configured(
        settings,
        FfmpegStatus {
            available: false,
            version: String::new(),
            supports_webp: false,
            supports_vp9: false,
            error: None,
        },
    )
    .await?;
    let image = png()?;
    let first = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("post_key", "quota-first".into()),
            ("text", "first".into()),
        ],
        Some(&image),
    );
    let second = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("post_key", "quota-second".into()),
            ("text", "second".into()),
        ],
        Some(&image),
    );
    let (one, two) = tokio::join!(
        f.request("POST", "/posts", &first, MULTIPART),
        f.request("POST", "/posts", &second, MULTIPART)
    );
    let mut statuses = [one?.0, two?.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [303, 400]);
    assert_eq!(f.count("posts").await?, 1);
    assert_eq!(f.count("media").await?, 1);
    for _ in 0..50 {
        if f.count("storage_reservations").await? == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(f.count("storage_reservations").await?, 0);
    assert_eq!(
        std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
        1
    );
    assert_eq!(std::fs::read_dir(&f.state.paths.tmp_uploads)?.count(), 0);
    Ok(())
}

async fn delete_attachment_draft(f: &Fixture, draft: &social::drafts::Draft) -> anyhow::Result<()> {
    let body = format!("csrf={}&revision={}", f.session.csrf_token, draft.revision);
    assert_eq!(
        f.request(
            "POST",
            &format!("/drafts/{}/delete", draft.id),
            body.as_bytes(),
            FORM
        )
        .await?
        .0,
        303
    );
    assert_eq!(f.count("media").await?, 0);
    assert_eq!(
        std::fs::read_dir(&f.state.paths.uploads_originals)?.count(),
        0
    );
    Ok(())
}

#[tokio::test]
async fn readiness_and_requests_recover_stale_capture_but_preserve_live_or_unexpected_state()
-> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let marker = f.state.paths.tmp_dir.join("backup-capture.lock");
    std::fs::create_dir(&marker)?;
    let owner = crate::backup::backup_coordination_lock(&f.state.paths)?;
    assert_eq!(raw(&f, "GET", "/health/live", None, &[], "").await?.0, 200);
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 503);
    assert_eq!(raw(&f, "GET", "/home", None, &[], "").await?.0, 503);
    assert!(marker.is_dir());
    drop(owner);
    std::fs::write(marker.join("unexpected"), b"preserve evidence")?;
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 503);
    assert_eq!(raw(&f, "GET", "/home", None, &[], "").await?.0, 503);
    std::fs::remove_file(marker.join("unexpected"))?;
    assert_eq!(raw(&f, "GET", "/health/ready", None, &[], "").await?.0, 200);
    assert_eq!(raw(&f, "GET", "/home", None, &[], "").await?.0, 200);
    assert!(!marker.exists());
    Ok(())
}

#[tokio::test]
async fn composer_rejections_identify_fields_and_preserve_native_input() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let parent = social::create_post(
        &f.state.pool,
        &f.state.settings,
        Some(f.user_id),
        "Thread opener",
        None,
        &[],
    )
    .await?;
    let fields = [
        ("csrf", f.session.csrf_token.clone()),
        ("parent_post_id", parent.to_string()),
        ("text", "Keep <this> reply".into()),
        ("poll_options", "Only one choice".into()),
        ("poll_multiple", "1".into()),
    ];
    let enhanced = format!("{MULTIPART}Accept: application/json\r\nX-RustPost-Enhance: 1\r\n");
    let (status, response) = f
        .request("POST", "/posts", &multipart(&fields, None), &enhanced)
        .await?;
    assert_eq!(status, 400);
    assert!(response.contains(r#""field":"poll_options""#));
    assert!(response.contains("a poll needs 2 to 6 choices"));

    let mut schedule = fields.to_vec();
    schedule.push(("intent", "schedule".into()));
    let (status, response) = f
        .request("POST", "/posts", &multipart(&schedule, None), &enhanced)
        .await?;
    assert_eq!(status, 400);
    assert!(response.contains(r#""field":"scheduled_at""#));
    let (status, response) = f
        .request("POST", "/posts", &multipart(&schedule, None), MULTIPART)
        .await?;
    assert_eq!(status, 400);
    assert!(response.contains(r#"<details class="composer-more" open>"#));
    assert!(response.contains("<details open><summary>Schedule</summary>"));

    let (status, response) = f
        .request("POST", "/posts", &multipart(&fields, None), MULTIPART)
        .await?;
    assert_eq!(status, 400);
    assert!(response.contains("Keep &lt;this&gt; reply"));
    assert!(response.contains("Only one choice"));
    assert!(response.contains(r#"<details class="composer-more" open>"#));
    assert!(response.contains("<details open><summary>Add a poll</summary>"));
    assert!(response.contains("<details><summary>Schedule</summary>"));
    assert!(response.contains(r#"name="poll_multiple" value="1" checked"#));
    assert!(response.contains("Replying to"));
    assert!(response.contains(&format!(r#"name="parent_post_id" value="{parent}""#)));
    assert_eq!(f.count("posts").await?, 1);
    assert_eq!(f.count("drafts").await?, 0);
    Ok(())
}

#[tokio::test]
async fn composer_publish_links_to_post_and_keeps_native_redirect() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let csrf = ("csrf", f.session.csrf_token.clone());
    let enhanced = format!("{MULTIPART}Accept: application/json\r\nX-RustPost-Enhance: 1\r\n");
    let first = multipart(&[csrf.clone(), ("text", "Enhanced post".into())], None);
    let (status, response) = f.request("POST", "/posts", &first, &enhanced).await?;
    assert_eq!(status, 200);
    assert!(response.contains(r#""redirect":"/posts/1""#));
    let second_line = "界".repeat(f.state.settings.posts.max_text_chars - 2);
    let second = multipart(&[csrf, ("text", format!("🌿\r\n{second_line}"))], None);
    let (status, response) = f.request("POST", "/posts", &second, MULTIPART).await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /home#post-2"));
    let saved_text: String = f
        .state
        .pool
        .call(|conn| Ok(conn.query_row("SELECT text FROM posts WHERE id=2", [], |r| r.get(0))?))
        .await?;
    assert_eq!(saved_text, format!("🌿\n{second_line}"));
    Ok(())
}

#[tokio::test]
async fn profile_lengths_are_enforced_in_markup_and_direct_submissions() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    for (name, bio, status, message) in [
        (64, 240, 303, "saved=profile"),
        (65, 240, 400, "Display name must be 64 characters or fewer"),
        (64, 241, 400, "Bio must be 240 characters or fewer"),
    ] {
        let body = multipart(
            &[
                ("csrf", f.session.csrf_token.clone()),
                ("display_name", "é".repeat(name)),
                ("bio", "b".repeat(bio)),
            ],
            None,
        );
        let (code, page) = f.request("POST", "/settings", &body, MULTIPART).await?;
        assert_eq!(code, status);
        assert!(page.contains(message));
    }
    let (_, editor) = f.request("GET", "/settings", &[], "").await?;
    assert!(editor.contains(r#"name="display_name" maxlength="64""#));
    assert!(editor.contains(r#"name="bio" maxlength="240""#));
    assert!(editor.contains(&"é".repeat(64)));
    assert!(editor.contains(&"b".repeat(240)));
    Ok(())
}

#[tokio::test]
async fn profile_settings_keep_committed_media_and_clean_rejected_uploads() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let picture = png()?;
    let token = f.session.csrf_token.as_bytes();
    let (body, headers) = super::multipart(&[
        ("csrf", None, token),
        ("profile_picture", Some("avatar.png"), &picture),
        ("banner", Some("banner.png"), &picture),
        ("display_name", None, b"A<&\""),
        ("bio", None, b"<strong>text</strong>"),
        ("website", None, b"https://example.invalid/?a=b&c=d"),
        ("location", None, b"Local & private"),
        ("liked_posts_public", None, b"true"),
    ]);
    let (status, response) = f.request("POST", "/settings", &body, headers).await?;
    assert_eq!(status, 303, "{response}");
    assert!(response.contains("location: /settings?saved=profile#profile-save"));
    assert_eq!(f.count("media").await?, 2);
    let committed = f.files()?;
    assert!(
        committed
            .iter()
            .any(|path| path.starts_with(&f.state.paths.uploads_originals))
    );

    let (status, editor) = f.request("GET", "/settings", &[], "").await?;
    assert_eq!(status, 200);
    assert!(editor.contains(r#"value="A&lt;&amp;&quot;""#));
    assert!(editor.contains("&lt;strong&gt;text&lt;/strong&gt;"));
    assert!(editor.contains("data-profile-media-file"));
    assert!(editor.contains("Remove banner"));
    let (status, profile) = f.request("GET", "/users/CSRFUSER", &[], "").await?;
    assert_eq!(status, 200);
    assert!(profile.contains(r#"href="https://example.invalid/?a=b&amp;c=d""#));
    assert!(profile.contains("Local &amp; private"));
    assert!(profile.contains("profile-actions"));
    assert!(!profile.contains("<strong>text</strong>"));

    let big = vec![b'a'; 64 * 1024 + 1];
    for rejected in [
        vec![
            ("csrf", None, token),
            ("profile_picture", Some("extra.png"), picture.as_slice()),
            ("csrf", None, token),
        ],
        vec![
            ("csrf", None, token),
            ("banner", Some("extra.png"), picture.as_slice()),
            ("bio", None, big.as_slice()),
        ],
        vec![
            ("csrf", None, token),
            ("banner", Some("extra.png"), picture.as_slice()),
            ("website", None, b"mailto:local@example.invalid".as_slice()),
        ],
    ]
    .into_iter()
    .zip([403, 400, 400])
    {
        let (fields, expected) = rejected;
        let (body, headers) = super::multipart(&fields);
        assert_eq!(
            f.request("POST", "/settings", &body, headers).await?.0,
            expected
        );
        assert_eq!(f.count("media").await?, 2);
        assert_eq!(f.files()?, committed);
    }
    Ok(())
}

#[tokio::test]
async fn onboarding_shares_bounded_fields_without_losing_upload_ownership() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let picture = png()?;
    let token = f.session.csrf_token.as_bytes();
    assert_eq!(f.request("GET", "/onboarding", &[], "").await?.0, 200);
    let big = vec![b'a'; 64 * 1024 + 1];
    let (body, headers) = super::multipart(&[
        ("csrf", None, token),
        ("profile_picture", Some("onboarding.png"), &picture),
        ("bio", None, &big),
    ]);
    let (status, response) = f.request("POST", "/onboarding", &body, headers).await?;
    assert_eq!(status, 400);
    assert!(response.contains("a multipart form field is too large"));
    assert_eq!(f.request("GET", "/onboarding", &[], "").await?.0, 200);
    // A parser error drops PendingUploads, which completes cleanup asynchronously.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while f.count("media").await? != 0 || !f.files()?.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;

    let (body, headers) = super::multipart(&[
        ("csrf", None, token),
        ("profile_picture", Some("onboarding.png"), &picture),
        ("display_name", None, b"Onboarded"),
    ]);
    let (status, response) = f.request("POST", "/onboarding", &body, headers).await?;
    assert_eq!(status, 303, "{response}");
    assert!(response.contains("location: /home"));
    assert_eq!(f.request("GET", "/onboarding", &[], "").await?.0, 303);
    assert_eq!(f.count("media").await?, 1);
    let (status, editor) = f.request("GET", "/settings", &[], "").await?;
    assert_eq!(status, 200);
    assert!(editor.contains(r#"value="Onboarded""#));
    assert!(editor.contains("Remove profile picture"));
    Ok(())
}

#[tokio::test]
async fn notifications_accept_both_open_forms_and_keep_safe_return_navigation() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    let owner = f.user_id;
    let (first, second) = f.state.pool.call(move |conn| {
        let add = |name: &str| -> anyhow::Result<i64> {
            conn.execute(
                "INSERT INTO users(username,normalized_username,password_hash) VALUES(?1,?1,'unused')",
                [name],
            )?;
            let actor = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO notifications(user_id, actor_user_id, kind, message) VALUES (?, ?, 'follow', 'Fixture followed you')",
                params![owner, actor],
            )?;
            Ok(conn.last_insert_rowid())
        };
        Ok((add("fixtureone")?, add("fixturetwo")?))
    }).await?;
    let token = &f.session.csrf_token;
    let open = "/notifications/open";
    let (status, inbox) = f.request("GET", "/notifications", &[], "").await?;
    assert_eq!(status, 200);
    assert!(inbox.contains("2 unread notifications"));
    assert!(inbox.contains(r#"action="/notifications/open""#));

    for invalid in [
        format!("csrf=wrong&notification_ids={first}&return_to=%2Fhome"),
        format!("csrf={token}&notification_ids=-1&return_to=%2Fhome"),
        format!(
            "csrf={token}&notification_ids=&group_kind=follow&group_target_post_id=-1&return_to=%2Fhome"
        ),
    ] {
        let status = f.form(open, &invalid, "").await?.0;
        assert!(matches!(status, 400 | 403), "{status}");
        assert_eq!(
            social::unread_notification_count(&f.state.pool, owner).await?,
            2
        );
    }
    let (status, response) = f.form(
        open,
        &format!("csrf={token}&notification_ids={first}%2C{first}&return_to=%2Fusers%2Fcsrfuser%3Ftab%3Dposts%23activity"),
        "",
    ).await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /users/csrfuser?tab=posts#activity"));
    assert_eq!(
        social::unread_notification_count(&f.state.pool, owner).await?,
        1
    );

    let (status, response) = f
        .form(
            open,
            &format!("csrf={token}&notification_ids={second}&group_kind=follow&return_to=%2Fadmin"),
            "",
        )
        .await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /notifications"));
    assert_eq!(
        social::unread_notification_count(&f.state.pool, owner).await?,
        0
    );
    assert_eq!(
        f.form("/notifications/read", &format!("csrf={token}"), "")
            .await?
            .0,
        303
    );
    Ok(())
}
