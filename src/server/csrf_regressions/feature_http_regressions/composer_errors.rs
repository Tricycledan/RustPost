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
    assert_eq!(
        page.contains("data-composer-attachment-help open>"),
        upload.is_some(),
        "attachment help"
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
async fn enhanced_poll_rejection_returns_file_bound_descriptions() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let image = png()?;
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("text", None, b"Retry"),
        ("media", Some("one.png"), &image),
        ("media", Some("two.png"), &image),
        ("alt_0", None, b"First <photo>"),
        ("alt_1", None, b"Second photo"),
        ("poll_options", None, b"Same\nSame"),
    ]);
    let (code, response) = f
        .request("POST", "/posts", &body, &format!("{headers}{ENHANCED}"))
        .await?;
    assert_eq!(code, 400);
    let (_, json) = response.split_once("\r\n\r\n").context("JSON body")?;
    let error: serde_json::Value = serde_json::from_str(json)?;
    assert_eq!(error["field"], "poll_options");
    let saved = error["saved_descriptions"]
        .as_str()
        .context("saved descriptions")?;
    assert!(saved.contains("First &lt;photo&gt;"));
    assert!(saved.contains("Second photo"));
    for name in ["one.png", "two.png"] {
        assert!(saved.contains(&format!(r#"data-file-name="{name}" data-sha256=""#)));
    }
    assert!(!saved.contains(r#"data-sha256="""#));
    Ok(())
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
        // New descriptions stay with their files, not in the positional field.
        "Saved description for notes.txt<textarea name=\"saved_alt_0\" rows=\"2\">\nNew \"first\"\r\ncaption</textarea>",
        "Saved description for attachment 2<textarea name=\"saved_alt_1\" rows=\"2\">\nSecond caption</textarea>",
        "name=\"alt_lines\"></textarea>",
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
    assert!(!page.contains("data-saved-description"));
    Ok(())
}

/// The saved descriptions exactly as a browser would submit them again.
fn saved_fields(page: &str) -> anyhow::Result<Vec<(String, String)>> {
    let mut fields = Vec::new();
    for item in page.split("<fieldset data-saved-description ").skip(1) {
        let index = fields.len() / 2;
        let text = item
            .split_once(&format!("name=\"saved_alt_{index}\" rows=\"2\">\n"))
            .and_then(|(_, rest)| rest.split_once("</textarea>"))
            .context("saved description")?
            .0;
        let name = format!("saved_file_{index}");
        let file = hidden_value(item, &name)?;
        for (name, value) in [(format!("saved_alt_{index}"), text), (name, file.as_str())] {
            let value = html_escape::decode_html_entities(value).into_owned();
            fields.push((name, value));
        }
    }
    Ok(fields)
}

/// Attachment names, descriptions and NSFW flags of the only published post.
async fn published(f: &Fixture) -> anyhow::Result<Vec<(String, String, bool)>> {
    f.state
        .pool
        .call(|conn| {
            Ok(conn
                .prepare(
                    "SELECT m.original_filename,m.alt_text,m.is_nsfw FROM post_media p
                     JOIN media m ON m.id=p.media_id ORDER BY p.position",
                )?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<_, _>>()?)
        })
        .await
}

type Files<'a> = &'a [(&'a str, &'a [u8])];
type Fields<'a> = &'a [(&'a str, &'a str)];

struct Retry {
    f: Fixture,
    path: &'static str,
    revision: String,
    page: String,
}

impl Retry {
    /// Start from a saved text-only draft, or from the post form.
    async fn new(draft: bool) -> anyhow::Result<Self> {
        let f = Fixture::with_settings(small_limits()).await?;
        if !draft {
            return Ok(Self {
                f,
                path: "/posts",
                revision: "0".to_owned(),
                page: String::new(),
            });
        }
        let (body, kind) = submission(&f, "draft", &[("intent", "draft")], None);
        assert_eq!(f.request("POST", "/posts", &body, kind).await?.0, 303);
        let (_, page) = f.request("GET", "/drafts/1", &[], "").await?;
        Ok(Self {
            f,
            path: "/drafts/1",
            revision: hidden_value(&page, "revision")?,
            page: String::new(),
        })
    }

    /// Submit files and fields together with whatever the last page restored.
    async fn submit(
        &mut self,
        intent: &str,
        files: Files<'_>,
        fields: Fields<'_>,
    ) -> anyhow::Result<u16> {
        let saved = saved_fields(&self.page)?;
        let mut parts = vec![
            ("csrf", None, self.f.session.csrf_token.as_bytes()),
            ("revision", None, self.revision.as_bytes()),
            ("text", None, b"With images".as_slice()),
            ("nsfw", None, b"1"),
            ("intent", None, intent.as_bytes()),
        ];
        parts.extend(
            saved
                .iter()
                .map(|(name, value)| (name.as_str(), None, value.as_bytes())),
        );
        parts.extend(
            files
                .iter()
                .map(|(name, bytes)| ("media", Some(*name), *bytes)),
        );
        parts.extend(
            fields
                .iter()
                .map(|(name, value)| (*name, None, value.as_bytes())),
        );
        let (body, kind) = super::super::multipart(&parts);
        let (status, page) = self.f.request("POST", self.path, &body, kind).await?;
        self.page = page;
        Ok(status)
    }
}

fn oversized() -> anyhow::Result<Vec<u8>> {
    let mut image = png()?;
    image.resize(2049, 0);
    Ok(image)
}

#[tokio::test]
async fn a_corrected_draft_publishes_the_restored_nsfw_flag_and_caption() -> anyhow::Result<()> {
    let image = png()?;
    let files = [("one.png", image.as_slice()), ("two.png", &image)];
    // Without JavaScript the captions travel as lines, otherwise by index.
    for fields in [
        [("alt_lines", "First\r\nSecond"), ("unused", "")],
        [("alt_0", "First"), ("alt_1", "Second")],
    ] {
        let mut retry = Retry::new(true).await?;
        assert_eq!(retry.submit("schedule", &files, &fields).await?, 400);
        assert!(retry.page.contains("Choose a publication time in UTC."));
        assert!(retry.page.contains(r#"name="nsfw" value="1" checked>"#));
        assert_eq!(hidden_value(&retry.page, "revision")?, retry.revision);
        // A second rejection must not lose or duplicate them.
        assert_eq!(retry.submit("schedule", &files, &[]).await?, 400);
        assert_eq!(saved_fields(&retry.page)?.len(), 4);
        assert_eq!(retry.submit("publish", &files, &[]).await?, 303);
        assert_eq!(
            published(&retry.f).await?,
            [
                ("one.png".to_owned(), "First".to_owned(), true),
                ("two.png".to_owned(), "Second".to_owned(), true),
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn dropping_a_rejected_file_keeps_each_caption_with_its_own_image() -> anyhow::Result<()> {
    let (large, image) = (oversized()?, png()?);
    let both = [("oversize.png", large.as_slice()), ("pixel.png", &image)];
    let pixel = [("pixel.png", image.as_slice())];
    let expected = [("pixel.png".to_owned(), "Pixel".to_owned(), true)];
    for draft in [true, false] {
        for fields in [
            [("alt_lines", "Oversize picture\r\nPixel"), ("unused", "")],
            [("alt_0", "Oversize picture"), ("alt_1", "Pixel")],
        ] {
            let mut retry = Retry::new(draft).await?;
            let intent = if draft { "draft" } else { "publish" };
            assert_eq!(retry.submit(intent, &both, &fields).await?, 413);
            assert!(retry.page.contains(render::RESELECT_MEDIA));
            for shown in [
                "Saved description for oversize.png",
                "Oversize picture</textarea>",
                "Saved description for pixel.png",
                "Pixel</textarea>",
                "name=\"alt_lines\"",
            ] {
                assert!(retry.page.contains(shown), "{shown}: {}", retry.page);
            }
            if draft {
                let saved = &social::drafts::list(&retry.f.state.pool, retry.f.user_id).await?[0];
                assert_eq!(saved.text, "Keep <this> text");
                assert_eq!(saved.revision.to_string(), retry.revision);
                assert!(saved.media.is_empty());
                assert_eq!(hidden_value(&retry.page, "revision")?, retry.revision);
            }

            assert_eq!(retry.submit("publish", &pixel, &[]).await?, 303);
            assert_eq!(published(&retry.f).await?, expected);
            let (_, page) = retry.f.request("GET", "/posts/1", &[], "").await?;
            assert!(page.contains(r#"alt="Pixel""#), "{page}");
            assert!(!page.contains("Oversize picture"));
            for _ in 0..200 {
                if retry.f.count("media").await? == 1 && retry.f.files()?.len() == 1 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert_eq!(retry.f.count("media").await?, 1);
            assert_eq!(retry.f.files()?.len(), 1);
        }
    }
    Ok(())
}

#[tokio::test]
async fn changed_selections_never_borrow_another_files_caption() -> anyhow::Result<()> {
    let (large, image) = (oversized()?, png()?);
    let mut other = image.clone();
    other.push(0);
    let first = [("a.png", large.as_slice()), ("b.png", &image)];
    let fields = [("alt_0", "Caption A"), ("alt_1", "Caption B")];
    let row = |name: &str, alt: &str| (name.to_owned(), alt.to_owned(), true);
    let cases: [(Files<'_>, Fields<'_>, Vec<_>); 5] = [
        // Another picture under a saved name, in either position.
        (
            &[("a.png", &other), ("b.png", &image)],
            &[],
            vec![row("a.png", ""), row("b.png", "Caption B")],
        ),
        (&[("b.png", &other)], &[], vec![row("b.png", "")]),
        // The same files in another order.
        (
            &[("b.png", &image), ("a.png", &other)],
            &[],
            vec![row("b.png", "Caption B"), row("a.png", "")],
        ),
        // The author reassigns one line and leaves the other to be restored.
        (
            &[("a.png", &other), ("b.png", &image)],
            &[("alt_lines", "Caption A\r\n")],
            vec![row("a.png", "Caption A"), row("b.png", "Caption B")],
        ),
        // The script sends every field, so an empty one was left empty.
        (
            &[("b.png", &image)],
            &[("alt_0", "")],
            vec![row("b.png", "")],
        ),
    ];
    for (files, extra, expected) in cases {
        let mut retry = Retry::new(true).await?;
        assert_eq!(retry.submit("draft", &first, &fields).await?, 413);
        assert_eq!(retry.submit("publish", files, extra).await?, 303);
        assert_eq!(published(&retry.f).await?, expected);
    }

    // Unused text survives another rejection, and script edits replace it.
    let mut retry = Retry::new(true).await?;
    assert_eq!(retry.submit("draft", &first, &fields).await?, 413);
    for (edit, expected) in [
        ("Edited B", ["Edited B", "Caption A"].as_slice()),
        ("", &["Caption A"]),
    ] {
        let files = [("b.png", image.as_slice())];
        let status = retry.submit("schedule", &files, &[("alt_0", edit)]).await?;
        assert_eq!(status, 400);
        let texts: Vec<_> = saved_fields(&retry.page)?
            .into_iter()
            .step_by(2)
            .map(|(_, text)| text)
            .collect();
        assert_eq!(texts, expected);
    }
    Ok(())
}

/// Two pictures that differ only in their bytes, not in name or size.
#[tokio::test]
async fn an_equal_size_replacement_does_not_inherit_the_caption() -> anyhow::Result<()> {
    let decode = |data| base64::engine::general_purpose::STANDARD.decode(data);
    let red = decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAAD0lEQVR4AQEEAPv/AP8AAAMBAQCNHeWCAAAAAElFTkSuQmCC",
    )?;
    let blue = decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAAD0lEQVR4AQEEAPv/AAAA/wEDAQB8wnTbAAAAAElFTkSuQmCC",
    )?;
    assert_eq!(red.len(), blue.len());
    assert_ne!(red, blue);
    // Without JavaScript there is no indexed field. The script sends one after
    // checking the file: empty for blue, or whatever the author entered.
    let cases: [(&[u8], Fields<'_>, &str); 5] = [
        (&blue, &[], ""),
        (&blue, &[("alt_0", "")], ""),
        (&blue, &[("alt_0", "Blue pixel")], "Blue pixel"),
        (&red, &[], "Red pixel"),
        (&red, &[("alt_0", "")], ""),
    ];
    for draft in [true, false] {
        for (bytes, fields, expected) in cases {
            let mut retry = Retry::new(draft).await?;
            let status = retry
                .submit(
                    "schedule",
                    &[("sample.png", &red)],
                    &[("alt_0", "Red pixel")],
                )
                .await?;
            assert_eq!(status, 400);
            assert!(retry.page.contains("Red pixel</textarea>"));
            // The script compares both of these before it fills in a field.
            let digest = saved_fields(&retry.page)?
                .into_iter()
                .find(|(name, _)| name == "saved_file_0")
                .context("saved file")?
                .1;
            let digest: serde_json::Value = serde_json::from_str(&digest)?;
            let digest = digest["sha256"].as_str().context("digest")?;
            assert!(retry.page.contains(&format!(
                r#"data-file-name="sample.png" data-sha256="{digest}""#
            )));

            let files = [("sample.png", bytes)];
            assert_eq!(retry.submit("publish", &files, fields).await?, 303);
            assert_eq!(
                published(&retry.f).await?,
                [("sample.png".to_owned(), expected.to_owned(), true)]
            );
            let (_, page) = retry.f.request("GET", "/posts/1", &[], "").await?;
            assert_eq!(page.contains("Red pixel"), expected == "Red pixel");
            if !expected.is_empty() {
                assert!(page.contains(&format!(r#"alt="{expected}""#)), "{page}");
            }
            let stored = retry.f.files()?;
            assert_eq!(stored.len(), 1);
            assert_eq!(std::fs::read(&stored[0])?, bytes);
        }
    }
    Ok(())
}

#[tokio::test]
async fn removing_a_file_over_the_count_limit_keeps_the_last_caption() -> anyhow::Result<()> {
    let mut settings = small_limits();
    settings.posts.max_media_per_post = 1;
    let f = Fixture::with_settings(settings).await?;
    let image = png()?;
    let mut retry = Retry {
        f,
        path: "/posts",
        revision: "0".to_owned(),
        page: String::new(),
    };
    let files = [("NOTES.MD", b"# Notes".as_slice()), ("photo.png", &image)];
    let lines = [("alt_lines", "\r\nPhoto caption")];
    assert_eq!(retry.submit("publish", &files, &lines).await?, 400);
    assert!(retry.page.contains("too many media attachments"));
    assert!(!retry.page.contains("Saved description for NOTES.MD"));
    assert_eq!(
        retry
            .submit("publish", &[("photo.png", &image)], &[])
            .await?,
        303
    );
    assert_eq!(
        published(&retry.f).await?,
        [("photo.png".to_owned(), "Photo caption".to_owned(), true)]
    );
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
