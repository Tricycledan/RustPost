//! Authorization, content and units across the reporting routes.

use super::*;

const ROUTES: [&str; 3] = ["/admin/storage", "/admin/media", "/admin/health"];

#[tokio::test]
async fn reports_require_admin_even_when_empty() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    for path in ROUTES {
        for (token, expected) in [(None, 401), (Some(f.session.token.as_str()), 403)] {
            let (status, response) = raw(&f, "GET", path, token, &[], "").await?;
            assert_eq!(status, expected, "{path}");
            let html = String::from_utf8(response)?;
            for private in ["Logical uploaded bytes", "No media jobs yet.", "DB path"] {
                assert!(!html.contains(private));
            }
        }
    }
    f.grant_admin().await?;
    for path in ROUTES {
        let (code, page) = f.request("GET", path, &[], "").await?;
        assert_eq!(code, 200);
        if path == "/admin/storage" {
            assert!(page.contains("<h1>Storage</h1>"));
            assert!(page.contains("<dt>Logical uploaded bytes</dt><dd>0 B</dd>"));
            assert!(page.contains("<dt>Uploads in progress</dt><dd>0 B</dd>"));
            assert_eq!(page.matches("<dd>Unlimited</dd>").count(), 2);
            assert!(page.contains(r#"href="/admin/deep-settings">Change storage settings</a>"#));
        } else {
            assert!(page.contains(r#"data-testid="admin-card""#));
            assert!(page.contains(r#"<p class="muted">No media jobs yet.</p>"#));
        }
    }
    Ok(())
}

#[tokio::test]
async fn reports_escape_owner_names_and_failures_and_keep_the_largest_fifty() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    f.grant_admin().await?;
    f.state.pool.call(|conn| {
        let tx = conn.transaction()?;
        for size in 1..=51 {
            let name = if size == 51 { "<big&owner>".to_owned() } else { format!("small{size:02}") };
            tx.execute("INSERT INTO users(username,normalized_username,password_hash) VALUES(?1,?1,'unused')", [name])?;
            tx.execute(
                "INSERT INTO media(owner_user_id,original_filename,stored_path,public_path,mime_type,media_kind,byte_len)
                 VALUES(?, 'private.png', 'fixture.png', '/uploads/<file&name>', 'image/png', 'image', ?)",
                params![tx.last_insert_rowid(), size],
            )?;
        }
        tx.execute("INSERT INTO media_jobs(media_id,status,stderr_summary) VALUES(?,'error','<error>   &   details')", [tx.last_insert_rowid()])?;
        tx.execute("INSERT INTO storage_reservations(id,bytes) VALUES('one',1024), ('two',512)", [])?;
        tx.commit()?;
        Ok(())
    }).await?;
    let (code, storage) = f.request("GET", "/admin/storage", &[], "").await?;
    assert_eq!(code, 200);
    assert!(storage.contains("<dt>Logical uploaded bytes</dt><dd>1.2 KiB</dd>"));
    assert!(storage.contains("<dt>Uploads in progress</dt><dd>1.5 KiB</dd>"));
    assert!(storage.contains(
        "<h2>Largest accounts</h2><p>&lt;big&amp;owner&gt;: 51 B</p><p>small50: 50 B</p>"
    ));
    assert_eq!(storage.matches("<p>small").count(), 49);
    assert!(storage.contains("<p>small02: 2 B</p>"));
    assert!(!storage.contains("small01"));
    for path in ["/admin/media", "/admin/health"] {
        let (code, page) = f.request("GET", path, &[], "").await?;
        assert_eq!(code, 200);
        assert!(page.contains("<td>/uploads/&lt;file&amp;name&gt;</td>"));
        assert!(page.contains("<td>&lt;error&gt; &amp; details</td>"));
        assert!(!page.contains("private.png"));
    }
    Ok(())
}

#[tokio::test]
async fn storage_probe_failure_keeps_limits_and_owner_and_import_units() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.storage.max_upload_bytes = 3 << 29;
    settings.storage.max_user_upload_bytes = 3 << 19;
    settings.accounts.max_archive_upload_bytes = 64 * 1024;
    settings.accounts.max_archive_expanded_bytes = 1 << 30;
    let mut f = Fixture::with_settings(settings).await?;
    f.grant_admin().await?;
    upload_image(&f, &f.session, IMAGE, "publish").await?;
    let (code, owner) = f.request("GET", "/media/processing", &[], "").await?;
    assert_eq!(code, 200);
    assert!(owner.contains(&format!(
        "Your uploaded bytes: {} B. Active account quota: 1.5 MiB.",
        png()?.len()
    )));
    let (code, import) = f.request("GET", "/settings/import", &[], "").await?;
    assert_eq!(code, 200);
    assert!(import.contains(
        "Maximum compressed archive size: 64.0 KiB. Maximum expanded media size: 1.0 GiB."
    ));

    // The outer snapshot guard would reject a missing root before the probe.
    // Serve just the admin routes with the fixture's database still available.
    f.task.abort();
    let _ = (&mut f.task).await;
    let mut paths = f.state.paths.clone();
    paths.data_dir = f.directory.path().join("missing");
    let state = AppState::new(
        f.state.pool.clone(),
        f.state.settings.clone(),
        paths,
        f.state.ffmpeg.clone(),
        f.state.tor.clone(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    f.address = listener.local_addr()?;
    f.task = tokio::spawn(async move {
        let _ = axum::serve(listener, admin_routes::routes().with_state(state)).await;
    });
    let (code, page) = f.request("GET", "/admin/storage", &[], "").await?;
    assert_eq!(code, 200);
    assert!(page.contains("<dd>Unavailable; review the filesystem and storage settings.</dd>"));
    assert!(page.contains("<dt>Free-space admission target</dt><dd>0 B</dd>"));
    assert!(page.contains("<dt>Instance upload quota</dt><dd>1.5 GiB</dd>"));
    assert!(page.contains("<dt>Per-account upload quota</dt><dd>1.5 MiB</dd>"));
    Ok(())
}
