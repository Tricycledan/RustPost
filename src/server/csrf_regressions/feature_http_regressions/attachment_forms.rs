//! What the pickers offer, what they disclose and what readers then receive.

use super::*;

const DOCUMENT_LIMIT: usize = 1024 * 1024;
const PREVIEW_LIMIT: usize = 128 * 1024;

async fn publish(
    f: &Fixture,
    files: &[(&str, &[u8])],
    intent: &str,
) -> anyhow::Result<(u16, String)> {
    let mut fields = vec![
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("text", None, b"With files".as_slice()),
    ];
    fields.extend(
        files
            .iter()
            .map(|(name, bytes)| ("media", Some(*name), *bytes)),
    );
    fields.push(("alt_1", None, b"Second file caption"));
    fields.push(("intent", None, intent.as_bytes()));
    let (body, headers) = super::super::multipart(&fields);
    f.request("POST", "/posts", &body, headers).await
}

/// Public URL and description for each attachment, in selection order.
async fn media(f: &Fixture) -> anyhow::Result<Vec<(String, String)>> {
    f.state
        .pool
        .call(|conn| {
            let mut query = conn.prepare("SELECT public_path, alt_text FROM media ORDER BY id")?;
            Ok(query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
}

fn body(response: &[u8]) -> anyhow::Result<&[u8]> {
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .context("missing response body")?;
    Ok(&response[split + 4..])
}

#[tokio::test]
async fn both_pickers_offer_markdown_and_disclose_originals_before_publishing() -> anyhow::Result<()>
{
    let f = Fixture::new(30, 10).await?;
    let draft = attachment_draft(&f, "picker").await?;
    let post = social::create_post(
        &f.state.pool,
        &f.state.settings,
        Some(f.user_id),
        "thread",
        None,
        &[],
    )
    .await?;
    for path in [
        "/home".to_owned(),
        format!("/posts/{post}"),
        format!("/drafts/{}", draft.id),
    ] {
        let (status, page) = f.request("GET", &path, &[], "").await?;
        assert_eq!(status, 200);
        let input = page
            .split("<input")
            .find(|tag| tag.contains(r#"name="media""#))
            .context("attachment picker")?;
        let input = input.split_once('>').context("tag end")?.0;
        for kind in [
            "image/*",
            "video/mp4",
            "video/webm",
            "video/quicktime",
            ".md",
        ] {
            assert!(input.contains(kind), "{path}: {kind}");
        }
        let help = input
            .split_once(r#"aria-describedby=""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .context("picker description")?
            .0;
        assert!(page.contains(&format!(r#"id="{help}">Attach images"#)));
        for phrase in [
            "may receive your original file",
            "hidden details such as location",
            "not guaranteed to remove hidden details",
            "Download video",
            "Download original",
        ] {
            assert!(page.contains(phrase), "{path}: {phrase}");
        }
    }
    // Profile pictures remain images only.
    let (_, page) = f.request("GET", "/settings", &[], "").await?;
    assert!(page.contains(r#"accept="image/*""#));
    assert!(!page.contains(render::MEDIA_ACCEPT));
    Ok(())
}

#[tokio::test]
async fn mixed_attachments_keep_order_and_markdown_downloads_exact_bytes() -> anyhow::Result<()> {
    const TEXT: &[u8] =
        b"\xef\xbb\xbf# Notes\r\n\r\n<script>alert(1)</script>\r\n\r\n![private](https://example.com/a.png)\r\n[ok](https://example.com/) [bad](javascript:alert(1))\r\n";
    let f = Fixture::new(30, 10).await?;
    let (status, page) = publish(&f, &[("NOTES.MD", TEXT), ("a.png", &png()?)], "publish").await?;
    assert_eq!(status, 303, "{page}");
    let saved = media(&f).await?;
    assert_eq!(saved.len(), 2);
    let (document, caption) = &saved[0];
    assert_eq!(
        std::path::Path::new(&document)
            .extension()
            .and_then(|ext| ext.to_str()),
        Some("md")
    );
    assert_eq!(caption, "");
    assert_eq!(saved[1].1, "Second file caption");

    let (_, post) = f.request("GET", "/posts/1", &[], "").await?;
    let reader = document.replace("/originals/", "/read/");
    assert!(post.contains(&format!(r#"href="{reader}">Read</a>"#)));
    assert!(post.contains(&format!(r#"href="{document}">Download original</a>"#)));

    let (status, response) = raw(&f, "GET", document, None, &[], "").await?;
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&response).contains("content-disposition: attachment"));
    assert_eq!(body(&response)?, TEXT);

    let (status, page) = raw(&f, "GET", &reader, None, &[], "").await?;
    let page = String::from_utf8(page)?;
    assert_eq!(status, 200);
    assert!(page.contains("<h1>Notes</h1>"));
    assert!(page.contains("&lt;script&gt;"));
    assert!(page.contains("[Image omitted]"));
    assert!(page.contains(r#"href="https://example.com/""#));
    for blocked in ["<script", "<img", "a.png", "href=\"javascript"] {
        assert!(!page.contains(blocked), "{blocked}");
    }
    Ok(())
}

#[tokio::test]
async fn markdown_limits_offer_the_original_when_preview_is_unavailable() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.moderation.posts_per_minute = 50;
    let f = Fixture::with_settings(settings.clone()).await?;
    let sized = |length| {
        let mut text = b"# Sized\n\n".to_vec();
        text.resize(length, b'a');
        text
    };
    for (bytes, preview) in [
        (sized(PREVIEW_LIMIT), Ok("<h1>Sized</h1>")),
        (sized(PREVIEW_LIMIT + 1), Err("exceeds the 128 KiB preview")),
        (sized(DOCUMENT_LIMIT), Err("exceeds the 128 KiB preview")),
        (b"# Bad \xff text".to_vec(), Err("not valid UTF-8")),
    ] {
        let (status, page) = publish(&f, &[("notes.md", &bytes)], "publish").await?;
        assert_eq!(status, 303, "{page}");
        let document = media(&f).await?.pop().context("saved document")?.0;
        let reader = document.replace("/originals/", "/read/");
        let (status, page) = f.request("GET", &reader, &[], "").await?;
        assert_eq!(status, 200);
        match preview {
            Ok(text) => assert!(page.contains(text)),
            Err(reason) => {
                assert!(page.contains("Preview unavailable") && page.contains(reason));
            }
        }
        assert!(page.contains(&format!(r#"href="{document}">Download original</a>"#)));
        let (status, response) = raw(&f, "GET", &document, None, &[], "").await?;
        assert_eq!(status, 200);
        assert!(body(&response)? == bytes, "changed {} bytes", bytes.len());
    }
    let (status, _) = publish(&f, &[("notes.md", &sized(DOCUMENT_LIMIT + 1))], "publish").await?;
    assert_eq!(status, 413);

    settings.media.max_image_size = 300;
    let f = Fixture::with_settings(settings).await?;
    for (length, expected) in [(300, 303), (301, 413)] {
        let (status, page) = publish(&f, &[("notes.md", &sized(length))], "publish").await?;
        assert_eq!(status, expected, "{page}");
    }
    Ok(())
}

#[tokio::test]
async fn markdown_drafts_are_owner_only_and_have_no_image_prompt() -> anyhow::Result<()> {
    let f = Fixture::new(30, 10).await?;
    let viewer =
        auth::register_user(&f.state.pool, &f.state.settings, "viewer", PASSWORD, false).await?;
    let viewer = auth::create_session(&f.state.pool, viewer).await?;
    let (status, page) = publish(&f, &[("notes.md", b"# Private")], "draft").await?;
    assert_eq!(status, 303, "{page}");
    let draft = &social::drafts::list(&f.state.pool, f.user_id).await?[0];
    let document = &draft.media[0].public_path;
    let reader = document.replace("/originals/", "/read/");
    let routes = [document.as_str(), reader.as_str()];
    for path in routes {
        private_upload(&f, "GET", path, Some(&f.session.token), "", 200).await?;
        for token in [Some(viewer.token.as_str()), None] {
            private_upload(&f, "GET", path, token, "", 404).await?;
        }
    }
    let path = format!("/drafts/{}", draft.id);
    let (_, page) = f.request("GET", &path, &[], "").await?;
    assert!(page.contains(r#"name="retain_media""#));
    assert!(!page.contains("existing_alt_"));

    let id = draft.media[0].id.to_string();
    let (form, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("revision", None, draft.revision.to_string().as_bytes()),
        ("text", None, b"Published"),
        ("retain_media", None, id.as_bytes()),
        ("intent", None, b"publish"),
    ]);
    let (status, page) = f.request("POST", &path, &form, headers).await?;
    assert_eq!(status, 303, "{page}");
    for token in [Some(viewer.token.as_str()), None] {
        assert_eq!(raw(&f, "GET", document, token, &[], "").await?.0, 200);
        assert_eq!(raw(&f, "GET", &reader, token, &[], "").await?.0, 200);
    }
    Ok(())
}

#[tokio::test]
async fn originals_are_served_while_queued_and_after_failed_conversion() -> anyhow::Result<()> {
    let image = png()?;
    for (keep, available) in [(false, true), (true, true), (false, false), (true, false)] {
        let mut settings = Settings::default();
        settings.storage.min_free_bytes = 0;
        settings.media.keep_original_uploads = keep;
        settings.media.ffmpeg_path = "missing-converter-fixture".to_owned();
        let f = Fixture::configured(
            settings,
            FfmpegStatus {
                available,
                version: "fixture".to_owned(),
                supports_webp: available,
                supports_vp9: available,
                error: None,
            },
        )
        .await?;
        assert_eq!(publish(&f, &[("a.png", &image)], "publish").await?.0, 303);
        let state = &f.state;
        for attempt in 0..2 {
            let path = &media(&f).await?[0].0;
            assert!(path.starts_with("/uploads/originals/"), "{keep} {attempt}");
            let (status, response) = raw(&f, "GET", path, None, &[], "").await?;
            assert_eq!(status, 200);
            assert_eq!(body(&response)?, image);
            // The converter does not exist, so queued work can only fail.
            let worked = media::jobs::process_next(
                &state.pool,
                &state.settings,
                &state.paths,
                &state.ffmpeg,
            )
            .await?;
            assert_eq!(worked, available && attempt == 0);
        }
    }
    Ok(())
}
