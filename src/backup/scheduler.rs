//! Scheduler for the backup subsystem.

use super::*;

/// # Errors
/// Returns an error if the schedule cannot be checked or a due capture or retention pass
/// fails.
pub fn run_automatic_backup_if_due(
    base_paths: &RuntimePaths,
    settings: &Settings,
) -> anyhow::Result<Option<PathBuf>> {
    if !settings.backup.enabled || !settings.backup.automatic_enabled {
        return Ok(None);
    }
    let mut paths = RuntimePaths::from_data_dir(base_paths.data_dir.clone())
        .with_tor_data_dir(&settings.tor.data_dir)
        .with_backup_dir(&settings.backup.backup_dir);
    paths.settings_path.clone_from(&base_paths.settings_path);
    crate::runtime::layout::require_current(&paths)?;
    fs::create_dir_all(&paths.backups_dir)?;
    if !automatic_backup_due(&paths, &settings.backup)? {
        return Ok(None);
    }
    let _temp_operation = crate::runtime::begin_temp_operation();
    let mut lock = OperationLock::acquire(&paths)?;
    if !automatic_backup_due(&paths, &settings.backup)? {
        return Ok(None);
    }
    let archive = create_backup_inner(
        &paths,
        OptionalComponents {
            assets: true,
            tor_keys: settings.backup.automatic_include_tor_keys,
        },
        BackupKind::Automatic,
        Some(&mut lock),
    )?;
    apply_retention(&paths, &settings.backup)?;
    Ok(Some(archive))
}

pub fn spawn_automatic_scheduler(
    base_paths: RuntimePaths,
    settings_path: PathBuf,
    shutdown_rx: watch::Receiver<bool>,
) {
    let _task = spawn_automatic_scheduler_observed(
        base_paths,
        settings_path,
        shutdown_rx,
        crate::console::operations::Operations::default(),
    );
}

#[must_use]
pub fn spawn_automatic_scheduler_observed(
    base_paths: RuntimePaths,
    settings_path: PathBuf,
    mut shutdown_rx: watch::Receiver<bool>,
    operations: crate::console::operations::Operations,
) -> tokio::task::JoinHandle<()> {
    use crate::console::operations::TaskState;
    tokio::spawn(async move {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            operations.set(
                0,
                TaskState::Running,
                "checking schedule / creating archive if due",
            );
            let check_paths = base_paths.clone();
            let check_settings = settings_path.clone();
            let result = tokio::task::spawn_blocking(move || {
                Settings::load(&check_settings).and_then(|settings| {
                    settings.validate()?;
                    let enabled = settings.backup.enabled && settings.backup.automatic_enabled;
                    run_automatic_backup_if_due(&check_paths, &settings)
                        .map(|archive| (enabled, archive))
                })
            })
            .await;
            match result {
                Ok(Ok((_, Some(path)))) => {
                    operations.set(
                        0,
                        TaskState::Succeeded,
                        "archive created and retention completed",
                    );
                    info!(archive = %path.display(), "automatic backup created");
                }
                Ok(Ok((true, None))) => {
                    operations.set(0, TaskState::Skipped, "no automatic backup due");
                }
                Ok(Ok((false, None))) => {
                    operations.set(0, TaskState::Skipped, "automatic backup disabled");
                }
                Ok(Err(error)) => {
                    operations.set(
                        0,
                        TaskState::Failed,
                        crate::console::operations::failure_reason(&error),
                    );
                    warn!(diagnostic = crate::console::operations::failure_reason(&error), error = %error, "automatic backup check failed");
                }
                Err(error) => {
                    operations.set(0, TaskState::Failed, "backup worker failed");
                    warn!(error = %error, "automatic backup worker failed");
                }
            }
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() { break; }
                }
                () = tokio::time::sleep(Duration::from_secs(AUTOMATIC_CHECK_INTERVAL_SECS)) => {}
            }
        }
    })
}

/// # Errors
/// Returns an error if the backup inventory cannot be read or an expired archive cannot be
/// removed.
pub fn apply_retention(paths: &RuntimePaths, settings: &BackupSettings) -> anyhow::Result<usize> {
    // list_backups orders timestamped filenames newest first. Only classified,
    // readable automatic archives count toward the protected minimum.
    let automatic = list_backups(paths)?
        .into_iter()
        .filter(|archive| archive.automatic && archive.manifest_valid)
        .filter_map(|archive| {
            let metadata = archive.path.symlink_metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some((archive, metadata.modified().ok()?))
        });
    remove_expired(retention_candidates(automatic, settings, SystemTime::now()))
}

fn retention_candidates<T>(
    newest_first: impl Iterator<Item = (T, SystemTime)>,
    settings: &BackupSettings,
    now: SystemTime,
) -> impl Iterator<Item = T> {
    let max_age = Duration::from_secs(settings.retention_max_age_days.saturating_mul(86_400));
    newest_first
        .skip(settings.retention_keep_last.max(1))
        .filter_map(move |(archive, modified)| {
            let age = now.duration_since(modified).ok()?;
            (!max_age.is_zero() && age > max_age).then_some(archive)
        })
}

fn remove_expired(archives: impl Iterator<Item = BackupArchiveInfo>) -> anyhow::Result<usize> {
    let mut deleted = 0;
    for archive in archives {
        fs::remove_file(&archive.path)
            .with_context(|| format!("failed to remove old backup {}", archive.filename))?;
        deleted += 1;
    }
    Ok(deleted)
}

pub(super) fn automatic_backup_due(
    paths: &RuntimePaths,
    settings: &BackupSettings,
) -> anyhow::Result<bool> {
    let Some(latest) = list_backups(paths)?
        .into_iter()
        .filter(|archive| archive.automatic && archive.manifest_valid)
        .max_by(|left, right| left.filename.cmp(&right.filename))
    else {
        return Ok(true);
    };
    let modified = fs::metadata(latest.path)?.modified()?;
    let interval = Duration::from_secs(settings.automatic_interval_minutes.saturating_mul(60));
    Ok(modified.elapsed().unwrap_or(Duration::ZERO) >= interval)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_protects_the_minimum_and_includes_the_exact_cutoff() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let survivors = |days, ages: &[u64]| {
            let settings = BackupSettings {
                retention_keep_last: 2,
                retention_max_age_days: days,
                ..BackupSettings::default()
            };
            let inventory = ages
                .iter()
                .map(|&age| now - Duration::from_secs(age))
                .enumerate();
            let expired = retention_candidates(inventory, &settings, now).collect::<Vec<_>>();
            (0..ages.len())
                .filter(|i| !expired.contains(i))
                .collect::<Vec<_>>()
        };
        let day = 86_400;
        assert_eq!(survivors(1, &[day + 1]), [0]);
        assert_eq!(survivors(1, &[day + 1; 2]), [0, 1]);
        assert_eq!(survivors(1, &[day + 1; 4]), [0, 1]);
        assert_eq!(survivors(1, &[1, 2, 3]), [0, 1, 2]);
        assert_eq!(survivors(1, &[1, 2, day - 1, day, day + 1]), [0, 1, 2, 3]);
        assert_eq!(survivors(0, &[day + 1; 4]), [0, 1, 2, 3]);
    }

    #[test]
    fn retention_only_removes_eligible_automatic_archives() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(dir.path().to_owned());
        paths.ensure()?;
        let mut builder = Builder::new(Vec::new());
        let manifest = create::build_manifest(None, false, &BTreeSet::new(), &[]);
        create::append_bytes(
            &mut builder,
            MANIFEST_PATH,
            toml::to_string(&manifest)?.as_bytes(),
            0o600,
            EntryType::Regular,
        )?;
        let bytes = builder.into_inner()?;
        let newest = "rustpost-auto-20260103T000000000000Z.tar";
        let fresh = "rustpost-auto-20260102T000000000000Z.tar";
        let expired = "rustpost-auto-20260101T000000000000Z.tar";
        let manual = "rustpost-20260104T000000000000Z.tar";
        let safety = "rustpost-pre-restore-20260105T000000000000Z.tar";
        let unknown = "rustpost-unknown.tar";
        let unreadable = "rustpost-auto-20260106T000000000000Z.tar";
        for name in [newest, fresh, expired, manual, safety, unknown, unreadable] {
            let mut file = File::create(paths.backups_dir.join(name))?;
            file.write_all(if name == unreadable {
                b"invalid"
            } else {
                &bytes
            })?;
            if name != fresh {
                file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))?;
            }
        }
        let mut settings = BackupSettings {
            retention_keep_last: 1,
            retention_max_age_days: 0,
            ..BackupSettings::default()
        };
        assert_eq!(apply_retention(&paths, &settings)?, 0);
        settings.retention_max_age_days = 30;
        assert_eq!(apply_retention(&paths, &settings)?, 1);
        assert!(!paths.backups_dir.join(expired).exists());
        for name in [newest, fresh, manual, safety, unknown, unreadable] {
            assert!(paths.backups_dir.join(name).is_file(), "{name}");
        }

        // A file disappearing after selection must surface as a failed operation.
        let selected = list_backups(&paths)?
            .into_iter()
            .filter(|a| a.filename == fresh);
        fs::rename(
            paths.backups_dir.join(fresh),
            paths.backups_dir.join("moved"),
        )?;
        let error = remove_expired(selected)
            .err()
            .context("expected a removal error")?;
        assert!(error.to_string().contains(fresh));
        assert_eq!(
            crate::console::operations::failure_reason(&error),
            "required file/directory missing"
        );
        Ok(())
    }
}
