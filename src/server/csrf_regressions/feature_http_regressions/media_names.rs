//! Storage names must be independent of owner metadata and of earlier file names.

use std::fs;

use super::*;

mod admission;
mod publication;
mod queue;
mod reports;

const IMAGE: &str = "family-marker.jpg";
const VIDEO: &str = "location-marker.mov";
const MP4: &[u8] = b"\0\0\0\x14ftypisom\0\0\0\0isom";

async fn post_attachment(f: &Fixture, name: &str, bytes: &[u8]) -> anyhow::Result<u16> {
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("text", None, name.as_bytes()),
        ("media", Some(name), bytes),
    ]);
    Ok(f.request("POST", "/posts", &body, headers).await?.0)
}

fn opaque(path: &str, directory: &str, extension: &str) -> anyhow::Result<Uuid> {
    let name = path
        .strip_prefix(&format!("/uploads/{directory}/"))
        .and_then(|name| name.strip_suffix(&format!(".{extension}")))
        .with_context(|| format!("unexpected media URL {path}"))?;
    let key = Uuid::parse_str(name).with_context(|| format!("descriptive key {path}"))?;
    assert_eq!(key.get_version_num(), 4);
    assert_eq!(name, key.simple().to_string());
    Ok(key)
}

struct Attachment {
    id: i64,
    owner: i64,
    kind: String,
    mime: String,
    state: String,
    source_hash: String,
    stored_hash: Option<String>,
    public: String,
    original: Option<String>,
    thumbnail: Option<String>,
    canonical: Option<i64>,
    alt: String,
    nsfw: bool,
    size: usize,
}

async fn attachment(f: &Fixture, name: &'static str) -> anyhow::Result<Attachment> {
    let root = f.state.paths.data_dir.clone();
    f.state.pool.call(move |conn| {
        let mut query = conn.prepare(
            "SELECT owner_user_id, public_path, original_public_path, thumbnail_public_path,
                    canonical_media_id, alt_text, is_nsfw, byte_len, stored_path, original_path, thumbnail_path,
                    media_kind, mime_type, conversion_state, id, original_sha256, normalized_sha256
             FROM media WHERE original_filename=?",
        )?;
        let mut rows = query.query([name])?;
        let row = rows.next()?.context("missing owner filename")?;
        let item = Attachment {
            owner: row.get(0)?,
            public: row.get(1)?,
            original: row.get(2)?,
            thumbnail: row.get(3)?,
            canonical: row.get(4)?,
            alt: row.get(5)?,
            nsfw: row.get(6)?,
            size: usize::try_from(row.get::<_, i64>(7)?)?,
            kind: row.get(11)?,
            mime: row.get(12)?,
            state: row.get(13)?,
            id: row.get(14)?,
            source_hash: row.get(15)?,
            stored_hash: row.get(16)?,
        };
        for (column, url) in [(8, Some(&item.public)), (9, item.original.as_ref()), (10, item.thumbnail.as_ref())] {
            let path = row.get::<_, Option<String>>(column)?.map(std::path::PathBuf::from);
            assert_eq!(path, url.map(|url| root.join(url.trim_start_matches('/'))));
        }
        assert!(rows.next()?.is_none());
        Ok(item)
    }).await
}

async fn upload_pair(f: &Fixture) -> anyhow::Result<()> {
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("text", None, b"Two attachments"),
        ("alt_0", None, b"Image description"),
        ("nsfw", None, b"1"),
        // Misleading suffixes must not override the types detected in the bytes.
        ("media", Some(IMAGE), &png()?),
        ("media", Some(VIDEO), MP4),
    ]);
    let (status, page) = f.request("POST", "/posts", &body, headers).await?;
    assert_eq!(status, 303, "{page}");
    Ok(())
}

async fn check_pair(f: &Fixture, imported: bool) -> anyhow::Result<Vec<Uuid>> {
    let mut keys = Vec::new();
    for (name, directory, extension, bytes) in [
        (IMAGE, "images", "png", png()?),
        (VIDEO, "videos", "mp4", MP4.to_vec()),
    ] {
        let file = attachment(f, name).await?;
        assert_eq!(file.owner, f.user_id);
        assert_eq!(file.size, bytes.len());
        assert!(file.nsfw);
        if name == IMAGE {
            assert_eq!(file.alt, "Image description");
        }
        let root = if imported { directory } else { "originals" };
        keys.push(opaque(&file.public, root, extension)?);
        if !imported {
            assert_eq!(file.original.as_ref(), Some(&file.public));
        }
        let (status, response) = raw(f, "GET", &file.public, None, &[], "").await?;
        assert_eq!(status, 200);
        assert!(response.ends_with(&bytes));
    }
    assert_eq!(f.files()?.len(), 2);
    Ok(keys)
}

async fn import(f: &Fixture, owner: i64, bytes: &[u8]) -> anyhow::Result<usize> {
    let path = f.directory.path().join("incoming.tar.gz");
    fs::write(&path, bytes)?;
    let report = portability::import_account(
        &f.state.pool,
        &f.state.paths,
        &f.state.settings,
        owner,
        &path,
    )
    .await?;
    Ok(report.media_imported)
}

#[tokio::test]
async fn upload_export_and_import_separate_keys_from_owner_names() -> anyhow::Result<()> {
    let source = Fixture::new(30, 10).await?;
    upload_pair(&source).await?;
    let original_keys = check_pair(&source, false).await?;
    let bytes = source.archive().await?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
    let mut names = Vec::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let path = entry.path()?;
        assert!(!path.to_string_lossy().contains("marker"));
        if path == std::path::Path::new("media.json") {
            let media: Vec<serde_json::Value> = serde_json::from_reader(entry)?;
            for item in media {
                names.push(
                    item["original_filename"]
                        .as_str()
                        .context("missing export name")?
                        .to_owned(),
                );
            }
        }
    }
    names.sort();
    assert_eq!(names, [IMAGE, VIDEO]);
    let dest = Fixture::new(30, 10).await?;
    assert_eq!(import(&dest, dest.user_id, &bytes).await?, 2);
    let new_keys = check_pair(&dest, true).await?;
    assert!(new_keys.iter().all(|key| !original_keys.contains(key)));
    Ok(())
}

async fn upload_image(
    f: &Fixture,
    session: &auth::Session,
    name: &str,
    intent: &str,
) -> anyhow::Result<()> {
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, session.csrf_token.as_bytes()),
        ("text", None, b"An attachment"),
        ("intent", None, intent.as_bytes()),
        ("media", Some(name), &png()?),
    ]);
    let (status, page) = raw(f, "POST", "/posts", Some(&session.token), &body, headers).await?;
    assert_eq!(status, 303, "{}", String::from_utf8_lossy(&page));
    Ok(())
}

#[tokio::test]
async fn second_owner_reuses_private_bytes_without_an_extra_url() -> anyhow::Result<()> {
    const OTHER: &str = "second-marker.png";
    let f = Fixture::new(30, 10).await?;
    let id =
        auth::register_user(&f.state.pool, &f.state.settings, "second", PASSWORD, false).await?;
    let other = auth::create_session(&f.state.pool, id).await?;
    upload_image(&f, &f.session, IMAGE, "draft").await?;
    let first = attachment(&f, IMAGE).await?;
    opaque(&first.public, "originals", "png")?;
    private_upload(&f, "GET", &first.public, Some(&f.session.token), "", 200).await?;
    for token in [None, Some(other.token.as_str())] {
        private_upload(&f, "GET", &first.public, token, "", 404).await?;
    }
    upload_image(&f, &other, OTHER, "publish").await?;
    let second = attachment(&f, OTHER).await?;
    assert_eq!(attachment(&f, IMAGE).await?.owner, f.user_id);
    assert_eq!(second.owner, id);
    assert_eq!(second.size, first.size);
    assert_eq!(second.public, first.public);
    assert!(second.canonical.is_some());
    assert!(second.original.is_none() && second.thumbnail.is_none());
    assert_eq!(f.files()?.len(), 1);
    public_upload(&f, &first.public, None).await
}

const LEGACY: &str = "/uploads/originals/old-lake-day-c3fd8938e43473b0.png";
const OLD_THUMB: &str = "/uploads/thumbs/1-profile.webp";
const OLD_NAME: &str = "Old Lake Day.png";

fn legacy_archive(
    directory: &std::path::Path,
    settings: &Settings,
) -> anyhow::Result<std::path::PathBuf> {
    use sha2::Digest as _;
    let paths = RuntimePaths::from_data_dir(directory.join("source"));
    paths.ensure()?;
    fs::write(&paths.settings_path, toml::to_string(settings)?)?;
    let image = paths.data_dir.join(LEGACY.trim_start_matches('/'));
    let thumb = paths.data_dir.join(OLD_THUMB.trim_start_matches('/'));
    let bytes = png()?;
    fs::write(&image, &bytes)?;
    fs::write(&thumb, b"RIFF0000WEBPold")?;
    let mut hash = String::new();
    for byte in sha2::Sha256::digest(&bytes) {
        write!(hash, "{byte:02x}")?;
    }
    let conn = rusqlite::Connection::open(&paths.database_path)?;
    conn.execute_batch(include_str!("../../../../tests/fixtures/schema-v4.sql"))?;
    conn.execute_batch(
        "INSERT INTO users(id,username,normalized_username,password_hash) VALUES(1,'prior','prior','fixture');
         INSERT INTO posts(id,user_id,text) VALUES(1,1,'Old post');",
    )?;
    conn.execute(
        "INSERT INTO media(id,owner_user_id,original_filename,stored_path,public_path,mime_type,media_kind,
                           byte_len,original_path,original_public_path,original_sha256,normalized_sha256,
                           thumbnail_path,thumbnail_public_path)
         VALUES(1,1,?1,?2,?3,'image/png','image',?4,?2,?3,?5,?5,?6,?7)",
        params![OLD_NAME, image.to_str(), LEGACY, i64::try_from(bytes.len())?, hash, thumb.to_str(), OLD_THUMB],
    )?;
    conn.execute(
        "INSERT INTO post_media(post_id,media_id,position) VALUES(1,1,0)",
        [],
    )?;
    let archive = backup::create_backup(&paths, false)?;
    // Normalization applies to the backup snapshot only.
    assert_eq!(crate::db::schema_version_from_connection(&conn)?, 4);
    assert_eq!(fs::read(image)?, bytes);
    Ok(archive)
}

async fn restored() -> anyhow::Result<Fixture> {
    let directory = tempfile::tempdir()?;
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    let archive = legacy_archive(directory.path(), &settings)?;
    let paths = RuntimePaths::from_data_dir(directory.path().join("restored"));
    paths.ensure()?;
    fs::write(&paths.settings_path, toml::to_string(&settings)?)?;
    backup::restore_backup(&paths, &archive, false)?;
    let pool = crate::db::connect(&paths.database_path).await?;
    crate::db::migrate(&pool).await?;
    let session = auth::create_session(&pool, 1).await?;
    let tor = crate::tor::validate_startup(&settings.tor);
    let ffmpeg = FfmpegStatus {
        available: false,
        version: String::new(),
        supports_webp: false,
        supports_vp9: false,
        error: None,
    };
    let state = AppState::new(pool, settings, paths, ffmpeg, tor);
    let (address, task) = Fixture::serve(&state).await?;
    Ok(Fixture {
        state,
        user_id: 1,
        session,
        address,
        task,
        directory,
    })
}

#[tokio::test]
async fn restored_links_survive_upload_and_import_reuse_and_restart() -> anyhow::Result<()> {
    const IMPORTED: &str = "imported-marker.png";
    let mut f = restored().await?;
    let before = f.files()?;
    let uploads = f.state.paths.data_dir.join("uploads");
    assert_eq!(
        before.iter().filter(|p| p.starts_with(&uploads)).count(),
        2,
        "{before:?}"
    );
    assert_eq!(attachment(&f, OLD_NAME).await?.public, LEGACY);
    public_upload(&f, LEGACY, None).await?;
    public_upload(&f, OLD_THUMB, None).await?;
    upload_image(&f, &f.session, IMAGE, "publish").await?;
    let other = Fixture::new(30, 10).await?;
    upload_image(&other, &other.session, IMPORTED, "publish").await?;
    let id = auth::register_user(
        &f.state.pool,
        &f.state.settings,
        "imported",
        PASSWORD,
        false,
    )
    .await?;
    assert_eq!(import(&f, id, &other.archive().await?).await?, 1);
    f.restart().await?;
    assert_eq!(f.files()?, before);
    for (name, owner, canonical) in [
        (OLD_NAME, f.user_id, None),
        (IMAGE, f.user_id, Some(1)),
        (IMPORTED, id, Some(1)),
    ] {
        let item = attachment(&f, name).await?;
        assert_eq!(item.owner, owner);
        assert_eq!(item.public, LEGACY);
        assert_eq!(item.canonical, canonical);
    }
    let (status, response) = raw(&f, "GET", LEGACY, None, &[], "").await?;
    assert_eq!(status, 200);
    assert!(response.ends_with(&png()?));
    public_upload(&f, OLD_THUMB, None).await
}

fn encoders() -> FfmpegStatus {
    FfmpegStatus {
        available: true,
        version: "fixture".to_owned(),
        supports_webp: true,
        supports_vp9: true,
        error: None,
    }
}

#[cfg(unix)]
fn converter(dir: &std::path::Path) -> anyhow::Result<(Settings, FfmpegStatus)> {
    use std::os::unix::fs::PermissionsExt as _;
    let program = dir.join("converter");
    // Only write a recognizable signature, and only into an existing,
    // empty reservation. Codec quality is outside this storage test.
    fs::write(
        &program,
        r#"#!/bin/sh
for output do :; done
[ -f "$output" ] && [ ! -s "$output" ] || exit 1
case "$output" in
  *.webp) printf 'RIFF0000WEBPfixture' > "$output";;
  *.webm) printf '\032\105\337\243\102\202\204webm%0256d' 0 > "$output";;
  *) exit 1;;
esac
"#,
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    let mut settings = Settings::default();
    settings.media.ffmpeg_path = program.to_string_lossy().into_owned();
    settings.media.keep_original_uploads = true;
    settings.storage.min_free_bytes = 0;
    Ok((settings, encoders()))
}

#[cfg(unix)]
#[tokio::test]
async fn each_conversion_and_profile_thumbnail_claims_a_fresh_key() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (settings, ffmpeg) = converter(dir.path())?;
    let f = Fixture::configured(settings.clone(), ffmpeg.clone()).await?;
    upload_pair(&f).await?;
    for (name, source, root, output) in [
        (IMAGE, "png", "images", "webp"),
        (VIDEO, "mp4", "videos", "webm"),
    ] {
        assert!(
            media::jobs::process_next(&f.state.pool, &settings, &f.state.paths, &ffmpeg).await?
        );
        let file = attachment(&f, name).await?;
        let original = file.original.context("missing retained original")?;
        assert_ne!(
            opaque(&original, "originals", source)?,
            opaque(&file.public, root, output)?
        );
        public_upload(&f, &original, None).await?;
        public_upload(&f, &file.public, None).await?;
    }
    assert_eq!(f.files()?.len(), 4);

    let profile = Fixture::configured(settings, ffmpeg).await?;
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, profile.session.csrf_token.as_bytes()),
        ("display_name", None, b"Profile"),
        ("profile_picture", Some(IMAGE), &png()?),
    ]);
    assert_eq!(
        profile
            .request("POST", "/settings", &body, headers)
            .await?
            .0,
        303
    );
    let avatar = attachment(&profile, IMAGE).await?;
    let original = avatar.original.context("missing avatar original")?;
    let thumb = avatar.thumbnail.context("missing thumbnail")?;
    let keys = std::collections::BTreeSet::from([
        opaque(&original, "originals", "png")?,
        opaque(&avatar.public, "images", "webp")?,
        opaque(&thumb, "thumbs", "webp")?,
    ]);
    assert_eq!(keys.len(), 3);
    assert_eq!(profile.files()?.len(), 3);
    public_upload(&profile, &thumb, None).await
}

#[cfg(unix)]
#[tokio::test]
async fn converted_profile_discards_only_the_unwanted_original() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut settings, ffmpeg) = converter(dir.path())?;
    settings.media.keep_original_uploads = false;
    let f = Fixture::configured(settings, ffmpeg).await?;
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("display_name", None, b"Profile"),
        ("profile_picture", Some(IMAGE), &png()?),
    ]);
    assert_eq!(f.request("POST", "/settings", &body, headers).await?.0, 303);
    let avatar = attachment(&f, IMAGE).await?;
    assert!(avatar.original.is_none());
    assert_eq!(fs::read_dir(&f.state.paths.uploads_originals)?.count(), 0);
    let thumbnail = avatar.thumbnail.context("missing thumbnail")?;
    public_upload(&f, &avatar.public, None).await?;
    public_upload(&f, &thumbnail, None).await?;
    assert_eq!(f.files()?.len(), 2);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn queued_conversion_keeps_legacy_input_and_names_the_new_variant_independently()
-> anyhow::Result<()> {
    let f = restored().await?;
    let (settings, ffmpeg) = converter(f.directory.path())?;
    f.state
        .pool
        .call(|conn| {
            conn.execute(
                "INSERT INTO media_work(media_id,status) VALUES(1,'queued')",
                [],
            )?;
            Ok(())
        })
        .await?;
    assert!(media::jobs::process_next(&f.state.pool, &settings, &f.state.paths, &ffmpeg).await?);
    let item = attachment(&f, OLD_NAME).await?;
    assert_eq!(item.original.as_deref(), Some(LEGACY));
    assert_eq!(item.thumbnail.as_deref(), Some(OLD_THUMB));
    opaque(&item.public, "images", "webp")?;
    for path in [LEGACY, OLD_THUMB, &item.public] {
        public_upload(&f, path, None).await?;
    }
    Ok(())
}

#[tokio::test]
async fn markdown_keeps_its_opaque_document_key_and_reader_after_import() -> anyhow::Result<()> {
    const NAME: &str = "notes-marker.md";
    const CONTENT: &[u8] = b"# Transfer notes\n\nContents";
    let source = Fixture::new(30, 10).await?;
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, source.session.csrf_token.as_bytes()),
        ("text", None, b"Document"),
        ("media", Some(NAME), CONTENT),
    ]);
    assert_eq!(
        source.request("POST", "/posts", &body, headers).await?.0,
        303
    );
    let dest = Fixture::new(30, 10).await?;
    assert_eq!(
        import(&dest, dest.user_id, &source.archive().await?).await?,
        1
    );
    for f in [&source, &dest] {
        let file = attachment(f, NAME).await?;
        opaque(&file.public, "originals", "md")?;
        let (status, bytes) = raw(f, "GET", &file.public, None, &[], "").await?;
        assert_eq!(status, 200);
        assert!(bytes.ends_with(CONTENT));
        let reader = file.public.replace("/originals/", "/read/");
        let (status, page) = f.request("GET", &reader, &[], "").await?;
        assert_eq!(status, 200);
        assert!(page.contains("Transfer notes"));
        assert_eq!(f.count("media_work").await?, 0);
    }
    Ok(())
}
