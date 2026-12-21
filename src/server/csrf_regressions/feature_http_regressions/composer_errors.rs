//! Correctable submissions get a reviewed reason. Internal failures stay private.

use super::*;

const ENHANCED: &str = "Accept: application/json\r\nX-RustPost-Enhance: 1\r\n";
const MARKER: &str = "synthetic-diagnostic";
const TABLES: [&str; 6] = [
    "posts",
    "post_requests",
    "drafts",
    "media",
    "notifications",
    "rate_limit_events",
];

struct Upload<'a> {
    name: &'a str,
    bytes: &'a [u8],
}

fn submission(
    f: &Fixture,
    key: &str,
    extra: &[(&str, &str)],
    upload: Option<&Upload<'_>>,
) -> (Vec<u8>, &'static str) {
    let mut fields = vec![
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("post_key", None, key.as_bytes()),
        ("text", None, b"Keep <this> text".as_slice()),
    ];
    if let Some(file) = upload {
        fields.push(("media", Some(file.name), file.bytes));
    }
    // Browsers send these after the file, so parsing must continue to them.
    fields.push(("alt_0", None, b"Keep this caption"));
    for (name, value) in extra {
        fields.push((name, None, value.as_bytes()));
    }
    super::super::multipart(&fields)
}

async fn assert_nothing_saved(f: &Fixture, files: &[std::path::PathBuf]) -> anyhow::Result<()> {
    // Rejected uploads and quota reservations are released in the background.
    for _ in 0..200 {
        if f.count("media").await? == 0
            && f.count("storage_reservations").await? == 0
            && f.files()? == files
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    for table in TABLES {
        assert_eq!(f.count(table).await?, 0, "{table}");
    }
    assert_eq!(f.count("storage_reservations").await?, 0);
    assert_eq!(f.files()?, files);
    Ok(())
}

async fn assert_rejected(
    f: &Fixture,
    extra: &[(&str, &str)],
    upload: Option<&Upload<'_>>,
    status: u16,
    field: Option<&str>,
    message: &str,
) -> anyhow::Result<()> {
    let files = f.files()?;
    let (body, headers) = submission(f, "rejected", extra, upload);
    let (code, response) = f
        .request("POST", "/posts", &body, &format!("{headers}{ENHANCED}"))
        .await?;
    assert_eq!(code, status, "{response}");
    assert!(response.contains("cache-control: no-store"));
    let (_, json) = response.split_once("\r\n\r\n").context("JSON body")?;
    let error: serde_json::Value = serde_json::from_str(json)?;
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|text| text.contains(message)),
        "{json}"
    );
    assert_eq!(error["field"].as_str(), field);

    let (code, page) = f.request("POST", "/posts", &body, headers).await?;
    assert_eq!(code, status, "{page}");
    assert!(page.contains("cache-control: no-store"));
    assert!(page.contains(message), "{message}: {page}");
    assert!(page.contains("Keep &lt;this&gt; text"));
    assert!(page.contains("Keep this caption"));
    for (name, value) in extra {
        if *name == "poll_options" {
            assert!(page.contains(value), "{name}");
        }
    }
    assert_eq!(
        page.contains(render::RESELECT_MEDIA),
        upload.is_some(),
        "reselection guidance"
    );
    assert_nothing_saved(f, &files).await
}

fn small_limits() -> Settings {
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.media.max_image_size = 2048;
    settings.media.max_video_size = 4096;
    settings
}

#[tokio::test]
async fn attachment_rejections_explain_the_fix_and_keep_the_other_fields() -> anyhow::Result<()> {
    let f = Fixture::with_settings(small_limits()).await?;
    let poll = [("poll_options", "First choice\nSecond choice")];
    let mut image = png()?;
    image.resize(2049, 0);
    let huge = vec![b' '; 4097];
    for (name, bytes, status, message) in [
        (
            "notes.txt",
            b"plain".as_slice(),
            400,
            "unsupported media type",
        ),
        ("..\\photo.png", b"plain", 400, "unsafe upload filename"),
        (
            "notes.md",
            b"a\0b",
            400,
            "Markdown attachments must be text",
        ),
        ("photo.png", &image, 413, "This image is larger than the"),
        ("photo.png", &huge, 413, "This file is larger than the"),
    ] {
        assert_rejected(
            &f,
            &poll,
            Some(&Upload { name, bytes }),
            status,
            None,
            message,
        )
        .await
        .with_context(|| format!("{name} {message}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn quota_queue_poll_and_rate_rejections_use_their_own_statuses() -> anyhow::Result<()> {
    let image = png()?;
    let photo = Upload {
        name: "photo.png",
        bytes: &image,
    };
    let mut settings = small_limits();
    settings.storage.max_user_upload_bytes = 10;
    settings.moderation.posts_per_minute = 0;
    let f = Fixture::with_settings(settings).await?;
    assert_rejected(
        &f,
        &[],
        Some(&photo),
        400,
        None,
        "your upload quota is reached",
    )
    .await?;
    assert_rejected(&f, &[], None, 429, None, "rate limit exceeded").await?;
    let choice = [("poll_options", "Only one choice")];
    assert_rejected(
        &f,
        &choice,
        None,
        400,
        Some("poll_options"),
        "2 to 6 choices",
    )
    .await?;

    // Descriptions of the extra files must not replace the useful reason.
    let mut settings = small_limits();
    settings.posts.max_media_per_post = 1;
    let f = Fixture::with_settings(settings).await?;
    let files = f.files()?;
    let (body, kind) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("text", None, b"Two files"),
        ("media", Some("one.png"), &image),
        ("media", Some("two.png"), &image),
        ("alt_0", None, b"First caption"),
        ("alt_1", None, b"Second caption"),
    ]);
    for headers in ["", ENHANCED] {
        let (status, response) = f
            .request("POST", "/posts", &body, &format!("{kind}{headers}"))
            .await?;
        assert_eq!(status, 400);
        assert!(
            response.contains("too many media attachments"),
            "{response}"
        );
    }
    assert_nothing_saved(&f, &files).await
}

#[tokio::test]
async fn access_failures_and_cancelled_uploads_save_nothing() -> anyhow::Result<()> {
    let f = Fixture::with_settings(small_limits()).await?;
    let files = f.files()?;
    let image = png()?;
    for headers in ["", ENHANCED] {
        let (body, kind) = super::super::multipart(&[
            ("csrf", None, b"forged"),
            ("text", None, b"forged"),
            ("media", Some("photo.png"), &image),
        ]);
        let headers = format!("{kind}{headers}");
        assert_eq!(f.request("POST", "/posts", &body, &headers).await?.0, 403);
        // A rejected file must not hide a missing form token.
        let (body, _) = super::super::multipart(&[("media", Some("notes.txt"), b"plain")]);
        assert_eq!(f.request("POST", "/posts", &body, &headers).await?.0, 403);
    }
    let photo = Upload {
        name: "photo.png",
        bytes: &image,
    };
    let (body, kind) = submission(&f, "cancelled", &[], Some(&photo));
    let head = format!(
        "POST /posts HTTP/1.0\r\nHost: {}\r\nCookie: rustpost_session={}\r\nContent-Length: {}\r\n{kind}\r\n",
        f.address,
        f.session.token,
        body.len()
    );
    let mut socket = tokio::net::TcpStream::connect(f.address).await?;
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(&body[..body.len() - 40]).await?;
    drop(socket);
    assert_nothing_saved(&f, &files).await
}

async fn sql(f: &Fixture, statement: &'static str) -> anyhow::Result<()> {
    f.state
        .pool
        .call(move |conn| {
            conn.execute_batch(statement)?;
            Ok(())
        })
        .await
}

fn assert_private(f: &Fixture, (status, response): &(u16, String)) {
    assert_eq!(*status, 500, "{response}");
    assert!(response.contains("internal server error"));
    assert!(response.contains("cache-control: no-store"));
    let root = f.state.paths.data_dir.to_string_lossy().into_owned();
    for private in [
        MARKER,
        root.as_str(),
        "uploads",
        "SQLITE",
        "no such table",
        "os error",
    ] {
        assert!(!response.contains(private), "{private}: {response}");
    }
}

#[tokio::test]
async fn storage_and_database_failures_stay_private_and_retry_once() -> anyhow::Result<()> {
    let f = Fixture::with_settings(small_limits()).await?;
    let initial = f.files()?;
    let image = png()?;
    let photo = Upload {
        name: "photo.png",
        bytes: &image,
    };
    let (post, kind) = submission(&f, "retry-key", &[], Some(&photo));
    let (draft, _) = submission(&f, "retry-draft", &[("intent", "draft")], Some(&photo));
    let enhanced = format!("{kind}{ENHANCED}");

    // Fail the upload record, the descriptions and each final write in turn.
    for (trigger, bodies) in [
        ("BEFORE INSERT ON media", [&post, &draft]),
        ("BEFORE INSERT ON post_requests", [&post, &post]),
        ("BEFORE INSERT ON drafts", [&draft, &draft]),
        ("BEFORE UPDATE OF alt_text ON media", [&post, &draft]),
    ] {
        f.state
            .pool
            .call(move |conn| {
                conn.execute_batch(&format!(
                    "CREATE TEMP TRIGGER fail_write {trigger}
                     BEGIN SELECT RAISE(ABORT, '{MARKER}'); END;"
                ))?;
                Ok(())
            })
            .await?;
        for (body, headers) in bodies.into_iter().zip([kind, &enhanced]) {
            assert_private(&f, &f.request("POST", "/posts", body, headers).await?);
        }
        sql(&f, "DROP TRIGGER fail_write").await?;
        assert_nothing_saved(&f, &initial).await.context(trigger)?;
    }

    // The request-key lookup runs before anything else is written.
    sql(&f, "ALTER TABLE post_requests RENAME TO hidden_requests").await?;
    for headers in [kind, &enhanced] {
        assert_private(&f, &f.request("POST", "/posts", &post, headers).await?);
    }
    sql(&f, "ALTER TABLE hidden_requests RENAME TO post_requests").await?;

    // A missing directory makes the filesystem report its path.
    let originals = &f.state.paths.uploads_originals;
    std::fs::remove_dir(originals)?;
    for headers in [kind, &enhanced] {
        assert_private(&f, &f.request("POST", "/posts", &post, headers).await?);
    }
    std::fs::create_dir(originals)?;
    assert_nothing_saved(&f, &initial).await?;

    for _ in 0..2 {
        let (status, response) = f.request("POST", "/posts", &post, kind).await?;
        assert_eq!(status, 303, "{response}");
        let (status, response) = f.request("POST", "/posts", &draft, kind).await?;
        assert_eq!(status, 303, "{response}");
    }
    assert_eq!(f.count("posts").await?, 1);
    assert_eq!(f.count("post_requests").await?, 1);
    assert_eq!(f.count("drafts").await?, 1);
    assert_eq!(f.quota().await?, 1);
    Ok(())
}

#[tokio::test]
async fn rejected_draft_edits_show_the_unsaved_values_without_saving() -> anyhow::Result<()> {
    let mut settings = small_limits();
    settings.moderation.posts_per_minute = 0;
    let f = Fixture::with_settings(settings).await?;
    let draft = attachment_draft(&f, "original").await?;
    let path = format!("/drafts/{}", draft.id);
    let files = f.files()?;
    let revision = draft.revision.to_string();
    let description = format!("existing_alt_{}", draft.media[0].id);
    let edit = |name, bytes| {
        super::super::multipart(&[
            ("csrf", None, f.session.csrf_token.as_bytes()),
            ("revision", None, revision.as_bytes()),
            ("text", None, b"Unsaved <edit>"),
            // Leaving out retain_media means the author unchecked it.
            (&description, None, b"Unsaved caption"),
            ("media", Some(name), bytes),
            ("alt_0", None, b"New \"first\"\r\ncaption"),
            ("alt_1", None, b"Second caption"),
            ("nsfw", None, b"1"),
            ("poll_options", None, b"Unsaved one\nUnsaved two"),
            ("intent", None, b"draft"),
        ])
    };
    let (body, kind) = edit("notes.txt", b"plain".as_slice());
    let (status, page) = f.request("POST", &path, &body, kind).await?;
    assert_eq!(status, 400, "{page}");
    for shown in [
        "unsupported media type",
        render::RESELECT_MEDIA,
        "Unsaved &lt;edit&gt;",
        "Unsaved caption",
        "Unsaved one\nUnsaved two",
        r#"name="nsfw" value="1" checked>"#,
        // One line per file without JavaScript, exact text for the script.
        "name=\"alt_lines\">\nNew &quot;first&quot; caption\nSecond caption</textarea>",
        r#"data-captions="{&quot;0&quot;:&quot;New \&quot;first\&quot;\r\ncaption&quot;,&quot;1&quot;:&quot;Second caption&quot;}""#,
        &format!(r#"name="retain_media" value="{}">"#, draft.media[0].id),
    ] {
        assert!(page.contains(shown), "{shown}: {page}");
    }
    assert_eq!(hidden_value(&page, "revision")?, revision);

    sql(
        &f,
        "CREATE TEMP TRIGGER fail_write BEFORE UPDATE ON drafts
         BEGIN SELECT RAISE(ABORT, 'synthetic-diagnostic'); END;",
    )
    .await?;
    let image = png()?;
    let (body, kind) = edit("photo.png", image.as_slice());
    assert_private(&f, &f.request("POST", &path, &body, kind).await?);
    sql(&f, "DROP TRIGGER fail_write").await?;
    for _ in 0..200 {
        if f.count("media").await? == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let saved = &social::drafts::list(&f.state.pool, f.user_id).await?[0];
    assert_eq!(saved.text, "original");
    assert_eq!(saved.revision, draft.revision);
    assert_eq!(saved.media.len(), 1);
    assert_eq!(saved.media[0].alt_text, "Original caption");
    assert_eq!(f.count("media").await?, 1);
    assert_eq!(f.files()?, files);

    // Here the edit is saved, and only its publication is refused.
    let (body, kind) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("revision", None, revision.as_bytes()),
        ("text", None, b"Saved edit"),
        ("intent", None, b"publish"),
    ]);
    let (status, page) = f.request("POST", &path, &body, kind).await?;
    assert_eq!(status, 429, "{page}");
    assert!(page.contains("Your draft was saved but not published: rate limit exceeded"));
    assert!(page.contains("Saved edit"));
    assert!(!page.contains(render::RESELECT_MEDIA));
    assert_eq!(f.count("posts").await?, 0);
    let saved = &social::drafts::list(&f.state.pool, f.user_id).await?[0];
    assert_eq!(saved.text, "Saved edit");
    assert_eq!(hidden_value(&page, "revision")?, saved.revision.to_string());
    assert!(page.contains(r#"name="nsfw" value="1">"#));
    assert!(!page.contains("data-captions"));
    Ok(())
}

/// Resubmit what the returned editor holds, with the image selected again.
#[tokio::test]
async fn a_corrected_draft_publishes_the_restored_nsfw_flag_and_caption() -> anyhow::Result<()> {
    // Without JavaScript the caption travels as a line, otherwise by index.
    for field in ["alt_lines", "alt_0"] {
        let f = Fixture::with_settings(small_limits()).await?;
        let (body, kind) = submission(&f, "draft", &[("intent", "draft")], None);
        assert_eq!(f.request("POST", "/posts", &body, kind).await?.0, 303);
        let image = png()?;
        let edit = |revision: &str, caption: &str, intent: &str| {
            super::super::multipart(&[
                ("csrf", None, f.session.csrf_token.as_bytes()),
                ("revision", None, revision.as_bytes()),
                ("text", None, b"With an image"),
                ("media", Some("photo.png"), &image),
                (field, None, caption.as_bytes()),
                ("nsfw", None, b"1"),
                ("intent", None, intent.as_bytes()),
            ])
        };
        let (_, page) = f.request("GET", "/drafts/1", &[], "").await?;
        let revision = hidden_value(&page, "revision")?;
        let (body, _) = edit(&revision, "Kept caption", "schedule");
        let (status, page) = f.request("POST", "/drafts/1", &body, kind).await?;
        assert_eq!(status, 400, "{page}");
        assert!(page.contains("Choose a publication time in UTC."));
        assert!(page.contains(r#"name="nsfw" value="1" checked>"#));
        let caption = page
            .split_once("name=\"alt_lines\">\n")
            .and_then(|(_, rest)| rest.split_once("</textarea>"))
            .context("restored caption")?
            .0;
        assert_eq!(caption, "Kept caption");
        assert!(page.contains(r#"data-captions="{&quot;0&quot;:&quot;Kept caption&quot;}""#));

        let revision = hidden_value(&page, "revision")?;
        let (body, _) = edit(&revision, caption, "publish");
        let (status, response) = f.request("POST", "/drafts/1", &body, kind).await?;
        assert_eq!(status, 303, "{response}");
        let saved = f
            .state
            .pool
            .call(|conn| {
                Ok(conn.query_row(
                    "SELECT m.is_nsfw,m.alt_text FROM post_media p JOIN media m ON m.id=p.media_id",
                    [],
                    |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?)),
                )?)
            })
            .await?;
        assert_eq!(saved, (true, "Kept caption".to_owned()));
    }
    Ok(())
}

#[tokio::test]
async fn failed_draft_publication_does_not_blame_the_author_for_a_database_error()
-> anyhow::Result<()> {
    let f = Fixture::with_settings(small_limits()).await?;
    let (body, kind) = submission(&f, "draft", &[("intent", "draft")], None);
    assert_eq!(f.request("POST", "/posts", &body, kind).await?.0, 303);
    let revision = social::drafts::list(&f.state.pool, f.user_id).await?[0].revision;
    sql(
        &f,
        "CREATE TEMP TRIGGER fail_write BEFORE INSERT ON posts
         BEGIN SELECT RAISE(ABORT, 'synthetic-diagnostic'); END;",
    )
    .await?;
    let revision = revision.to_string();
    let (body, kind) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("revision", None, revision.as_bytes()),
        ("text", None, b"Publish me"),
        ("intent", None, b"publish"),
    ]);
    assert_private(&f, &f.request("POST", "/drafts/1", &body, kind).await?);
    let saved = &social::drafts::list(&f.state.pool, f.user_id).await?[0];
    assert_eq!(saved.status, "failed");
    assert!(saved.error.contains("a problem on this site"));
    assert!(!saved.error.contains("Check"));
    assert!(!saved.error.contains(MARKER));
    Ok(())
}
