//! Hold an inspected candidate outside SQLite while a competing write commits.

use super::*;
use crate::media::handoff::during;
use admission::assert_no_staging;
use axum::extract::FromRequest as _;

const ALIAS: &str = "alias.png";
const OTHER: &str = "other.png";

async fn save(f: &Fixture, name: &str, bytes: &[u8]) -> anyhow::Result<i64> {
    let (body, content_type) = super::super::super::multipart(&[("media", Some(name), bytes)]);
    let request = axum::http::Request::builder()
        .header(
            header::CONTENT_TYPE,
            content_type
                .trim()
                .strip_prefix("Content-Type: ")
                .context("multipart header")?,
        )
        .body(Body::from(body))?;
    let mut form = Multipart::from_request(request, &()).await?;
    let field = form.next_field().await?.context("missing media")?;
    let state = &f.state;
    media::save_upload(
        &state.pool,
        &state.settings,
        &state.paths,
        &state.ffmpeg,
        Some(f.user_id),
        &mut media::UploadField::new(field),
    )
    .await
}

async fn check_alias(f: &Fixture, target: &'static str, alias: &'static str) -> anyhow::Result<()> {
    let current = attachment(f, target).await?;
    let copy = attachment(f, alias).await?;
    assert_eq!(copy.canonical, Some(current.id));
    assert_eq!(copy.public, current.public);
    assert_eq!(copy.mime, current.mime);
    assert_eq!(copy.stored_hash, current.stored_hash);
    let bytes = fs::read(
        f.state
            .paths
            .data_dir
            .join(copy.public.trim_start_matches('/')),
    )?;
    assert_eq!(
        infer::get(&bytes).context("stored bytes")?.mime_type(),
        copy.mime
    );
    assert_no_staging(f).await
}

#[cfg(unix)]
async fn convert(f: &Fixture) -> anyhow::Result<()> {
    let state = &f.state;
    assert!(
        media::jobs::process_next(&state.pool, &state.settings, &state.paths, &state.ffmpeg)
            .await?
    );
    assert_eq!(attachment(f, IMAGE).await?.mime, "image/webp");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn conversion_between_inspection_and_attachment_uses_current_variant() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = png()?;
    for keep in [false, true] {
        let (mut settings, ffmpeg) = converter(dir.path())?;
        settings.media.keep_original_uploads = keep;
        let f = Fixture::configured(settings, ffmpeg).await?;
        save(&f, IMAGE, &bytes).await?;
        let alias = during(save(&f, ALIAS, &bytes), convert(&f)).await?;
        check_alias(&f, IMAGE, ALIAS).await?;
        let item = attachment(&f, IMAGE).await?;
        assert_eq!(item.original.is_some(), keep);
        assert_eq!(item.source_hash, attachment(&f, ALIAS).await?.source_hash);
        assert_eq!(f.files()?.len(), 1 + usize::from(keep));
        let post = social::create_post(
            &f.state.pool,
            &f.state.settings,
            Some(f.user_id),
            "Attachment",
            None,
            &[alias],
        )
        .await?;
        let (status, page) = f.request("GET", &format!("/posts/{post}"), &[], "").await?;
        assert_eq!(status, 200);
        assert!(page.contains(&item.public));
        public_upload(&f, &item.public, None).await?;
    }
    Ok(())
}

// A different source with the same current bytes can match only by its normalized hash.
async fn target(f: &Fixture, normalized: bool) -> anyhow::Result<i64> {
    let id = save(f, IMAGE, &png()?).await?;
    if normalized {
        f.state
            .pool
            .call(move |conn| {
                conn.execute(
                    "UPDATE media SET original_sha256=? WHERE id=?",
                    params!["a".repeat(64), id],
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(id)
}

#[tokio::test]
async fn promotion_or_deletion_during_attachment_rechecks_both_hashes() -> anyhow::Result<()> {
    let bytes = png()?;
    for normalized in [false, true] {
        for promote in [false, true] {
            let f = Fixture::new(30, 10).await?;
            let id = target(&f, normalized).await?;
            if promote {
                save(&f, OTHER, &bytes).await?;
            }
            let alias = during(
                save(&f, ALIAS, &bytes),
                media::delete_media(&f.state.pool, &f.state.paths, id),
            )
            .await?;
            if promote {
                check_alias(&f, OTHER, ALIAS).await?;
            } else {
                let item = attachment(&f, ALIAS).await?;
                assert_eq!(item.id, alias);
                assert_eq!(item.canonical, None);
                assert_eq!(item.stored_hash.as_ref(), Some(&item.source_hash));
            }
            assert_eq!(f.files()?.len(), 1);
            assert_no_staging(&f).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn invalidation_cannot_clear_a_repaired_variant() -> anyhow::Result<()> {
    let bytes = png()?;
    for normalized in [false, true] {
        let f = Fixture::new(30, 10).await?;
        let id = target(&f, normalized).await?;
        let original = attachment(&f, IMAGE).await?;
        f.state
            .pool
            .call(move |conn| {
                conn.execute("UPDATE media SET mime_type='video/mp4' WHERE id=?", [id])?;
                Ok(())
            })
            .await?;
        during(
            save(&f, ALIAS, &bytes),
            f.state.pool.call(move |conn| {
                conn.execute("UPDATE media SET mime_type='image/png' WHERE id=?", [id])?;
                Ok(())
            }),
        )
        .await?;
        check_alias(&f, IMAGE, ALIAS).await?;
        let repaired = attachment(&f, IMAGE).await?;
        assert_eq!(repaired.source_hash, original.source_hash);
        assert_eq!(repaired.stored_hash, original.stored_hash);
        assert_eq!(f.files()?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn repeated_archive_bytes_share_one_file_but_keep_each_attachment() -> anyhow::Result<()> {
    let source = Fixture::new(30, 10).await?;
    upload_image(&source, &source.session, IMAGE, "publish").await?;
    upload_image(&source, &source.session, ALIAS, "publish").await?;
    source
        .state
        .pool
        .call(|conn| {
            conn.execute(
                "UPDATE media SET alt_text='Second caption', is_nsfw=1 WHERE original_filename=?",
                [ALIAS],
            )?;
            Ok(())
        })
        .await?;
    let dest = Fixture::new(30, 10).await?;
    assert_eq!(
        import(&dest, dest.user_id, &source.archive().await?).await?,
        2
    );
    check_alias(&dest, IMAGE, ALIAS).await?;
    let alias = attachment(&dest, ALIAS).await?;
    assert!(alias.nsfw);
    assert_eq!(alias.alt, "Second caption");
    assert_eq!(alias.size, png()?.len());
    assert!(!attachment(&dest, IMAGE).await?.nsfw);
    assert_eq!(dest.files()?.len(), 1);
    assert_eq!(dest.count("post_media").await?, 2);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn imports_use_converted_matches_before_during_and_after_copying() -> anyhow::Result<()> {
    #[derive(PartialEq)]
    enum Timing {
        Before,
        ConvertDuring,
        AppearDuring,
    }
    let source = Fixture::new(30, 10).await?;
    upload_image(&source, &source.session, ALIAS, "publish").await?;
    let archive = source.archive().await?;
    let dir = tempfile::tempdir()?;
    for timing in [Timing::Before, Timing::ConvertDuring, Timing::AppearDuring] {
        let (mut settings, ffmpeg) = converter(dir.path())?;
        settings.media.keep_original_uploads = false;
        let f = Fixture::configured(settings, ffmpeg).await?;
        let other =
            auth::register_user(&f.state.pool, &f.state.settings, "other", PASSWORD, false).await?;
        if timing != Timing::AppearDuring {
            upload_image(&f, &f.session, IMAGE, "publish").await?;
        }
        let incoming = import(&f, other, &archive);
        let count = if timing == Timing::Before {
            convert(&f).await?;
            incoming.await?
        } else {
            during(incoming, async {
                if timing == Timing::AppearDuring {
                    upload_image(&f, &f.session, IMAGE, "publish").await?;
                }
                convert(&f).await
            })
            .await?
        };
        assert_eq!(count, 1);
        check_alias(&f, IMAGE, ALIAS).await?;
        let alias = attachment(&f, ALIAS).await?;
        assert_eq!(alias.owner, other);
        assert_eq!(alias.size, png()?.len());
        assert_eq!(f.files()?.len(), 1);
        let (status, page) = f.request("GET", "/posts/2", &[], "").await?;
        assert_eq!(status, 200);
        assert!(page.contains(&alias.public));
        let (status, data) = raw(&f, "GET", &alias.public, None, &[], "").await?;
        assert_eq!(status, 200);
        assert!(data.ends_with(b"RIFF0000WEBPfixture"));
        let exported = f.directory.path().join("again.tar.gz");
        portability::export_account(
            &f.state.pool,
            &f.state.paths,
            other,
            &exported,
            portability::ArchiveLimits::from_settings(&f.state.settings),
        )
        .await?;
        let next = Fixture::new(30, 10).await?;
        assert_eq!(import(&next, next.user_id, &fs::read(exported)?).await?, 1);
        assert_eq!(attachment(&next, ALIAS).await?.mime, "image/webp");
        let (owner, post) = if timing == Timing::Before {
            (other, 2)
        } else {
            (f.user_id, 1)
        };
        social::delete_post(&f.state.pool, owner, post, false).await?;
        assert_eq!(f.count("media").await?, 1);
        public_upload(&f, &alias.public, None).await?;
    }
    Ok(())
}
