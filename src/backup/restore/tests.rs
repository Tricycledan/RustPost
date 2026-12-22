use super::*;
use crate::config::Config;

fn instance(root: &Path) -> anyhow::Result<RuntimePaths> {
    let mut paths = RuntimePaths::from_data_dir(root.join("data"));
    paths.settings_path = root.join("external.toml");
    paths.ensure()?;
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    fs::write(&paths.settings_path, toml::to_string(&settings)?)?;
    Connection::open(&paths.database_path)?
        .execute_batch(include_str!("../../db/schema/baseline.sql"))?;
    for path in [
        &paths.assets_dir,
        &paths.uploads_originals,
        &paths.uploads_images,
        &paths.uploads_videos,
        &paths.uploads_thumbs,
        &paths.tor_onion_service_dir,
    ] {
        fs::write(path.join("local"), b"keep me")?;
    }
    Ok(paths)
}

// Produce real format-1 headers, sizes and hashes even for contradictory plans.
fn package(
    root: &Path,
    settings: &Settings,
    include: bool,
    omit: &[&str],
    extra: &[&str],
) -> anyhow::Result<PathBuf> {
    let source = root.join("source.sqlite3");
    Connection::open(&source)?.execute_batch(include_str!("../../db/schema/baseline.sql"))?;
    let archive = root.join("incoming.tar");
    let mut tar = Builder::new(File::create(&archive)?);
    let dirs = required_archive_dirs(include)
        .into_iter()
        .chain(extra.iter().filter_map(|name| name.strip_suffix('/')))
        .filter(|name| !omit.contains(name))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    for dir in &dirs {
        create::append_bytes(&mut tar, dir, &[], 0o700, EntryType::Directory)?;
    }
    let config = root.join("incoming.toml");
    fs::write(&config, toml::to_string(settings)?)?;
    let inert = root.join("placeholder");
    fs::write(&inert, b"inert fixture")?;
    let mut files = Vec::new();
    for name in ["db/rustpost.sqlite3", "settings.toml"]
        .into_iter()
        .chain(extra.iter().copied().filter(|name| !name.ends_with('/')))
        .filter(|name| !omit.contains(name) || extra.contains(name))
    {
        let path = match name {
            "db/rustpost.sqlite3" => &source,
            "settings.toml" => &config,
            _ => &inert,
        };
        let mut file =
            create::archive_file(path.clone(), name, component_for_archive_path(name), 0o600)?;
        create::append_file(&mut tar, &mut file)?;
        files.push(file);
    }
    let manifest = create::build_manifest(Some(db::CURRENT_SCHEMA_VERSION), include, &dirs, &files);
    create::append_bytes(
        &mut tar,
        MANIFEST_PATH,
        toml::to_string(&manifest)?.as_bytes(),
        0o600,
        EntryType::Regular,
    )?;
    tar.finish()?;
    Ok(archive)
}

fn contents(paths: &RuntimePaths) -> anyhow::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut bytes = BTreeMap::new();
    for path in [
        &paths.settings_path,
        &paths.db_dir,
        &paths.assets_dir,
        &paths.tor_dir,
        &paths.data_dir.join("uploads"),
    ] {
        for entry in WalkDir::new(path) {
            let entry = entry?;
            if entry.file_type().is_file() {
                bytes.insert(entry.path().to_owned(), fs::read(entry.path())?);
            }
        }
    }
    Ok(bytes)
}

fn rejected(paths: &RuntimePaths, archive: &Path, consent: bool) -> anyhow::Result<()> {
    let before = contents(paths)?;
    let incoming = fs::read(archive)?;
    assert!(verify_backup(paths, archive, consent).is_err());
    assert_eq!(contents(paths)?, before);
    assert!(restore_backup(paths, archive, consent).is_err());
    assert_eq!(contents(paths)?, before);
    assert_eq!(fs::read(archive)?, incoming);
    assert!(list_backups(paths)?.is_empty());
    Ok(())
}

#[test]
fn restore_rejects_missing_wrong_kind_and_undeclared_components() -> anyhow::Result<()> {
    let cases: &[(bool, &[&str], &[&str], bool)] = &[
        (false, &["uploads/images"], &[], false),
        (false, &["db/rustpost.sqlite3"], &[], true),
        (false, &["settings.toml"], &[], false),
        (false, &["uploads/videos"], &["uploads/videos"], true),
        (false, &["assets"], &["assets"], false),
        (false, &["assets"], &["assets/inert"], true),
        (true, &["tor/onion-service"], &[], true),
        (true, &["tor/onion-service"], &["tor/onion-service"], true),
        (
            false,
            &[],
            &["tor/onion-service/", "tor/onion-service/inert"],
            true,
        ),
        (true, &[], &["tor/onion-service/inert"], false),
    ];
    for &(include, omit, extra, consent) in cases {
        let dir = tempfile::tempdir()?;
        let paths = instance(dir.path())?;
        let archive = package(dir.path(), &Settings::default(), include, omit, extra)?;
        rejected(&paths, &archive, consent)?;
    }
    Ok(())
}

#[test]
fn restore_skips_missing_assets_and_absent_or_empty_identity() -> anyhow::Result<()> {
    for (include, consent) in [(false, false), (false, true), (true, true)] {
        let dir = tempfile::tempdir()?;
        let paths = instance(dir.path())?;
        let archive = package(dir.path(), &Settings::default(), include, &["assets"], &[])?;
        let verification = verify_backup(&paths, &archive, consent)?;
        assert!(!verification.assets_checked && !verification.tor_keys_checked);
        let report = restore_backup(&paths, &archive, consent)?;
        assert!(!report.assets_restored && !report.tor_keys_restored);
        for path in [&paths.tor_onion_service_dir, &paths.assets_dir] {
            assert_eq!(fs::read(path.join("local"))?, b"keep me");
        }
        assert!(paths.uploads_images.is_dir());
        assert!(!paths.uploads_images.join("local").exists());
        let safety = report.pre_restore_backup.context("missing safety copy")?;
        let manifest = read_manifest_from_archive(&safety)?;
        assert!(!manifest.tor_keys_included);
        assert!(
            manifest
                .components
                .iter()
                .all(|entry| entry.component != "assets")
        );
        verify_backup(&paths, &safety, false)?;
    }
    Ok(())
}

#[test]
fn restore_rejects_collisions_and_unselected_identity_changes() -> anyhow::Result<()> {
    for (tor, backup) in [
        ("uploads/images", "backups"),
        ("db", "backups"),
        ("tor", "assets/nested"),
        ("custom", "custom/archives"),
        ("tor", "tmp"),
        ("other", "backups"),
        ("tor", "DB/nested/../backup"),
    ] {
        let dir = tempfile::tempdir()?;
        let paths = instance(dir.path())?;
        let mut settings = Settings::default();
        settings.tor.data_dir = tor.to_owned();
        settings.backup.backup_dir = backup.to_owned();
        let archive = package(dir.path(), &settings, false, &[], &[])?;
        rejected(&paths, &archive, false)?;
    }
    let dir = tempfile::tempdir()?;
    let mut paths = instance(dir.path())?;
    let archive = package(dir.path(), &Settings::default(), false, &[], &[])?;
    let inside = paths.uploads_images.join("incoming.tar");
    fs::copy(&archive, &inside)?;
    rejected(&paths, &inside, false)?;
    let nested = paths.assets_dir.join("settings.toml");
    fs::rename(&paths.settings_path, &nested)?;
    paths.settings_path = nested;
    rejected(&paths, &archive, false)
}

#[test]
fn restore_rolls_back_after_every_preserve_and_install() -> anyhow::Result<()> {
    for step in [Step::Preserve, Step::Install] {
        for index in 0..8 {
            let dir = tempfile::tempdir()?;
            let paths = instance(dir.path())?;
            let archive = package(
                dir.path(),
                &Settings::default(),
                true,
                &[],
                &["tor/onion-service/inert"],
            )?;
            let before = contents(&paths)?;
            let incoming = fs::read(&archive)?;
            let mut reached = 0;
            let result = restore_with(&paths, &archive, true, |phase, _| {
                if phase == step {
                    reached += 1;
                    anyhow::ensure!(reached != index + 1, "boundary failure");
                }
                Ok(())
            });
            let error = result.err().context("injection missed")?;
            assert!(
                format!("{error:#}").contains("previous runtime restored"),
                "{error:#}"
            );
            assert_eq!(reached, index + 1);
            assert_eq!(contents(&paths)?, before);
            assert_eq!(fs::read(&archive)?, incoming);
            crate::runtime::layout::require_current(&paths)?;
            assert_eq!(list_backups(&paths)?.len(), 1);
        }
    }
    Ok(())
}

#[test]
fn restore_retains_evidence_and_blocks_startup_if_rollback_fails() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = instance(dir.path())?;
    let archive = package(dir.path(), &Settings::default(), false, &[], &[])?;
    let incoming = fs::read(&archive)?;
    let previous = fs::read(&paths.database_path)?;
    let result = restore_with(&paths, &archive, false, |phase, root| {
        if phase == Step::Preserve && root.relative == "db" {
            fs::write(&root.live, b"unexpected")?;
            anyhow::bail!("interruption");
        }
        Ok(())
    });
    let error = result.err().context("rollback unexpectedly succeeded")?;
    assert!(
        format!("{error:#}").contains("rollback failed"),
        "{error:#}"
    );
    let evidence = fs::read_dir(&paths.data_dir)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".rustpost-restore-rollback-")
        })
        .context("missing rollback directory")?
        .path();
    assert!(evidence.join("recovery-paths.txt").is_file());
    assert_eq!(fs::read(evidence.join("db/rustpost.sqlite3"))?, previous);
    assert_eq!(fs::read(&archive)?, incoming);
    assert_eq!(list_backups(&paths)?.len(), 1);
    assert!(
        Config::load(
            Some(&paths.data_dir),
            Some(paths.settings_path.clone()),
            false
        )
        .is_err()
    );
    assert!(restore_backup(&paths, &archive, false).is_err());
    assert_eq!(fs::read(&paths.db_dir)?, b"unexpected");
    Ok(())
}

#[test]
fn restore_into_uninitialized_root_preserves_the_incoming_archive() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::default();
    settings.storage.min_free_bytes = 0;
    "custom/onion".clone_into(&mut settings.tor.data_dir);
    "site/backups".clone_into(&mut settings.backup.backup_dir);
    let archive = package(
        dir.path(),
        &settings,
        true,
        &[],
        &["tor/onion-service/inert"],
    )?;
    let original = fs::read(&archive)?;
    let mut paths = RuntimePaths::from_data_dir(dir.path().join("new instance"));
    paths.settings_path = dir.path().join("external/site.toml");
    verify_backup(&paths, &archive, true)?;
    assert!(!paths.data_dir.exists() && !paths.settings_path.exists());
    restore_backup(&paths, &archive, true)?;
    let opened = Config::load(Some(&paths.data_dir), Some(paths.settings_path), false)?;
    assert_eq!(
        opened.paths.backups_dir,
        opened.paths.data_dir.join("site/backups")
    );
    assert_eq!(
        fs::read(opened.paths.tor_onion_service_dir.join("inert"))?,
        b"inert fixture"
    );
    assert_eq!(fs::read(archive)?, original);
    Ok(())
}

#[test]
fn offline_lease_and_recheck_block_unsafe_installs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = instance(dir.path())?;
    let archive = package(dir.path(), &Settings::default(), false, &[], &[])?;
    let before = contents(&paths)?;
    let lease = crate::runtime::acquire_server_lease(&paths)?;
    verify_backup(&paths, &archive, false)?;
    assert!(restore_backup(&paths, &archive, false).is_err());
    assert_eq!(contents(&paths)?, before);
    drop(lease);
    let plan = RestorePlan::rehearse(&paths, &archive, false)?;
    let staged = &plan.roots.last().context("missing roots")?.staged;
    fs::remove_dir(staged)?;
    assert!(plan.recheck(&archive).is_err());
    fs::write(staged, b"wrong kind")?;
    assert!(plan.recheck(&archive).is_err());
    assert_eq!(contents(&paths)?, before);
    Ok(())
}

#[cfg(unix)]
#[test]
fn aliased_settings_or_media_parent_cannot_redirect_a_restore() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let mut paths = instance(dir.path())?;
    let archive = package(dir.path(), &Settings::default(), false, &[], &[])?;
    let alias = dir.path().join("alias");
    symlink(&paths.uploads_images, &alias)?;
    let external = paths.settings_path.clone();
    paths.settings_path = alias.join("config.toml");
    fs::copy(&external, &paths.settings_path)?;
    rejected(&paths, &archive, false)?;
    paths.settings_path = external;
    let uploads = paths.data_dir.join("uploads");
    let outside = dir.path().join("outside");
    fs::rename(&uploads, &outside)?;
    symlink(&outside, &uploads)?;
    rejected(&paths, &archive, false)?;
    assert_eq!(fs::read(outside.join("images/local"))?, b"keep me");
    Ok(())
}

#[test]
fn consent_cannot_overwrite_an_unconfigured_identity() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = instance(dir.path())?;
    let mut settings = Settings::default();
    "other".clone_into(&mut settings.tor.data_dir);
    let dormant = paths.data_dir.join("other/onion-service");
    fs::create_dir_all(&dormant)?;
    fs::write(dormant.join("inert"), b"preserve me")?;
    let archive = package(
        dir.path(),
        &settings,
        true,
        &[],
        &["tor/onion-service/inert"],
    )?;
    rejected(&paths, &archive, true)?;
    assert_eq!(fs::read(dormant.join("inert"))?, b"preserve me");
    Ok(())
}
