//! New upload policy must not become an allow-list for historical media.

use super::*;

pub(super) async fn assert_no_staging(f: &Fixture) -> anyhow::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while f.count("storage_reservations").await? != 0 {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert!(
        !f.files()?
            .iter()
            .any(|file| file.starts_with(&f.state.paths.tmp_dir))
    );
    Ok(())
}

#[tokio::test]
async fn sniffed_uploads_at_each_limit_round_trip_with_new_uploads_disabled() -> anyhow::Result<()>
{
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    settings.moderation.posts_per_minute = 50;
    settings.media.max_image_size = 257;
    settings.media.max_video_size = 258;
    settings
        .media
        .allowed_image_mime_types
        .push("image/bmp".into());
    settings
        .media
        .allowed_video_mime_types
        .push("video/mpeg".into());
    let source = Fixture::with_settings(settings.clone()).await?;
    settings.media.allowed_image_mime_types.clear();
    settings.media.allowed_video_mime_types.clear();
    let dest = Fixture::with_settings(settings).await?;
    let before = dest.files()?;
    let cases: &[(&str, &str, &str, &[u8])] = &[
        ("jpeg.bin", "image/jpeg", "jpg", b"\xff\xd8\xff"),
        ("png.bin", "image/png", "png", &png()?),
        ("gif.bin", "image/gif", "gif", b"GIF89a\x01\0\x01\0"),
        ("webp.bin", "image/webp", "webp", b"RIFF0000WEBPfixture"),
        ("bmp.bin", "image/bmp", "img", b"BM"),
        (
            "webm.bin",
            "video/webm",
            "webm",
            b"\x1a\x45\xdf\xa3\x42\x82\x84webm",
        ),
        ("mp4.bin", "video/mp4", "mp4", MP4),
        (
            "mov.bin",
            "video/quicktime",
            "mov",
            b"\0\0\0\x14ftypqt  \0\0\0\0",
        ),
        ("mpeg.bin", "video/mpeg", "mp4", b"\0\0\x01\xb3"),
        ("text.md", "text/markdown", "md", b"# Historical attachment"),
    ];
    for &(name, mime, _, prefix) in cases {
        let mut bytes = prefix.to_vec();
        bytes.resize(if mime.starts_with("video/") { 258 } else { 257 }, b' ');
        assert_eq!(post_attachment(&source, name, &bytes).await?, 303, "{mime}");
        if mime != "text/markdown" {
            assert_eq!(post_attachment(&dest, name, &bytes).await?, 400, "{mime}");
        }
        bytes.push(b' ');
        assert_eq!(post_attachment(&source, name, &bytes).await?, 413, "{mime}");
    }
    assert_no_staging(&dest).await?;
    assert_eq!(dest.files()?, before);
    assert_eq!(dest.count("media").await?, 0);
    assert_eq!(
        import(&dest, dest.user_id, &source.archive().await?).await?,
        cases.len()
    );
    for (f, expected_state) in [(&source, "original"), (&dest, "imported")] {
        assert_no_staging(f).await?;
        assert_eq!(f.count("media_work").await?, 0);
        assert_eq!(f.files()?.len(), cases.len());
        for &(name, mime, extension, prefix) in cases {
            let row = attachment(f, name).await?;
            opaque(&row.public, "originals", extension)?;
            assert_eq!(
                row.kind,
                if mime == "text/markdown" {
                    "markdown"
                } else {
                    mime.split_once('/').context("family")?.0
                }
            );
            assert_eq!(row.mime, mime);
            assert_eq!(row.state, expected_state);
            let stored = fs::read(
                f.state
                    .paths
                    .data_dir
                    .join(row.public.trim_start_matches('/')),
            )?;
            assert!(stored.starts_with(prefix));
            assert_eq!(stored.len(), row.size);
        }
    }
    Ok(())
}

fn with_media_field(bytes: &[u8], key: &str, value: &str) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;

    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut output = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let mut header = entry.header().clone();
        let mut content = Vec::new();
        entry.read_to_end(&mut content)?;
        if entry.path()? == std::path::Path::new("media.json") {
            let mut media: Vec<serde_json::Value> = serde_json::from_slice(&content)?;
            media[0][key] = value.into();
            content = serde_json::to_vec(&media)?;
            header.set_size(u64::try_from(content.len())?);
            header.set_cksum();
        }
        output.append(&header, content.as_slice())?;
    }
    Ok(output.into_inner()?.finish()?)
}

#[tokio::test]
async fn historical_archive_still_requires_consistent_kind_and_bytes() -> anyhow::Result<()> {
    let source = Fixture::new(30, 10).await?;
    upload_image(&source, &source.session, IMAGE, "publish").await?;
    let bytes = source.archive().await?;
    let dest = Fixture::new(30, 10).await?;
    let before = dest.files()?;
    for (key, value) in [("media_kind", "video"), ("mime_type", "image/gif")] {
        let malformed = with_media_field(&bytes, key, value)?;
        assert!(import(&dest, dest.user_id, &malformed).await.is_err());
        assert_no_staging(&dest).await?;
        assert_eq!(dest.files()?, before);
        for table in ["posts", "media", "account_imports"] {
            assert_eq!(dest.count(table).await?, 0);
        }
    }
    let old = with_media_field(&bytes, "mime_type", "image/PNG")?;
    assert_eq!(import(&dest, dest.user_id, &old).await?, 1);
    Ok(())
}
