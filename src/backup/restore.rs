//! Restore for the backup subsystem.

use super::*;
use std::fmt::Write as _;

/// Rehearses and installs the selected archive components while the instance is offline.
///
/// # Errors
/// Returns an error if exclusive ownership, rehearsal, safety capture or installation fails. A
/// failed rollback reports the directory containing the originals.
pub fn restore_backup(
    paths: &RuntimePaths,
    archive_path: &Path,
    include_tor_keys: bool,
) -> anyhow::Result<RestoreReport> {
    restore_with(paths, archive_path, include_tor_keys, |_, _| Ok(()))
}

fn restore_with(
    paths: &RuntimePaths,
    archive_path: &Path,
    include_tor_keys: bool,
    after: impl FnMut(Step, &plan::RestoreRoot) -> anyhow::Result<()>,
) -> anyhow::Result<RestoreReport> {
    let _temp_operation = crate::runtime::begin_temp_operation();
    plan::preflight(paths)?;
    paths.ensure_data_dir()?;
    let _offline = crate::runtime::acquire_server_lease(paths).context(
        "stop RustPost before restoring a backup; live restore cannot safely replace SQLite",
    )?;
    crate::runtime::layout::require_current(paths)?;
    let _lock = OperationLock::acquire(paths)?;
    let plan = RestorePlan::rehearse(paths, archive_path, include_tor_keys)?;
    let pre_restore_backup =
        create_backup_inner(&plan.safety, plan.components, BackupKind::PreRestore, None)
            .context("failed to create pre-restore safety backup")?;
    plan.recheck(archive_path)?;
    swap_staged_runtime(&plan, after).with_context(|| {
        format!(
            "failed to install restored runtime state; safety copy in {}",
            pre_restore_backup.display()
        )
    })?;
    Ok(RestoreReport {
        pre_restore_backup: Some(pre_restore_backup),
        tor_keys_restored: plan.components.tor_keys,
        assets_restored: plan.components.assets,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Preserve,
    Install,
}

fn swap_staged_runtime(
    plan: &RestorePlan,
    mut after: impl FnMut(Step, &plan::RestoreRoot) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let paths = &plan.safety;
    let rollback =
        crate::runtime::layout::private_directory(&paths.data_dir, ".rustpost-restore-rollback-")?
            .keep();
    let mut moved_live = Vec::<(PathBuf, PathBuf)>::new();
    let mut installed = Vec::new();
    let result = (|| -> anyhow::Result<()> {
        // Keep a durable description for operator recovery if power is lost.
        let roots = &plan.roots;
        let mut recovery = String::new();
        for root in roots {
            writeln!(
                recovery,
                "{} -> {}",
                root.relative,
                serde_json::to_string(&std::path::absolute(&root.live)?)?
            )?;
        }
        fs::write(rollback.join("recovery-paths.txt"), recovery)?;
        OpenOptions::new()
            .write(true)
            .open(rollback.join("recovery-paths.txt"))?
            .sync_all()?;
        #[cfg(unix)]
        {
            sync_directory(&rollback)?;
            sync_directory(&paths.data_dir)?;
        }
        for root in roots {
            if root.live.try_exists()? {
                let rollback_path = rollback.join(root.relative);
                if let Some(parent) = rollback_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(&root.live, &rollback_path).with_context(|| {
                    format!("failed to preserve live path {}", root.live.display())
                })?;
                moved_live.push((rollback_path, root.live.clone()));
                #[cfg(unix)]
                {
                    sync_directory(&rollback)?;
                    sync_directory(
                        rollback
                            .join(root.relative)
                            .parent()
                            .context("rollback parent missing")?,
                    )?;
                    sync_directory(root.live.parent().context("install parent missing")?)?;
                }
                after(Step::Preserve, root)?;
            }
            if let Some(parent) = root.live.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&root.staged, &root.live)
                .with_context(|| format!("failed to install {}", root.relative))?;
            installed.push(root);
            after(Step::Install, root)?;
        }
        #[cfg(unix)]
        if plan.components.tor_keys {
            restrict_tor_permissions(&paths.tor_onion_service_dir)?;
        }
        for path in &installed {
            sync_restored_tree(&path.live)?;
            #[cfg(unix)]
            sync_directory(path.live.parent().context("missing restore parent")?)?;
        }
        #[cfg(unix)]
        sync_directory(&paths.data_dir)?;
        Ok(())
    })();
    if let Err(error) = result {
        if let Err(rollback_error) = rollback_restore(&installed, &moved_live) {
            anyhow::bail!(
                "restore failed: {error:#}; rollback failed: {rollback_error:#}; preserved recovery files in {}",
                rollback.display()
            );
        }
        fs::remove_dir_all(&rollback)?;
        return Err(error).context("restore failed; previous runtime restored");
    }
    // If cleanup fails, keep recovery evidence and require operator attention.
    fs::remove_dir_all(&rollback)?;
    #[cfg(unix)]
    sync_directory(&paths.data_dir)?;
    Ok(())
}

fn sync_restored_tree(path: &Path) -> anyhow::Result<()> {
    for entry in WalkDir::new(path).contents_first(true).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_file() {
            OpenOptions::new()
                .write(true)
                .open(entry.path())?
                .sync_all()?;
        }
        #[cfg(unix)]
        if entry.file_type().is_dir() {
            sync_directory(entry.path())?;
        }
    }
    Ok(())
}

fn rollback_restore(
    installed: &[&plan::RestoreRoot],
    moved_live: &[(PathBuf, PathBuf)],
) -> anyhow::Result<()> {
    for path in installed.iter().rev() {
        fs::rename(&path.live, &path.staged)?;
        #[cfg(unix)]
        sync_directory(path.live.parent().context("missing rollback parent")?)?;
    }
    for (rollback_path, live_path) in moved_live.iter().rev() {
        if let Some(parent) = live_path.parent() {
            fs::create_dir_all(parent)?;
        }
        anyhow::ensure!(
            !live_path.try_exists()?,
            "unexpected path during rollback: {}",
            live_path.display()
        );
        fs::rename(rollback_path, live_path).with_context(|| {
            format!(
                "failed to restore live path {} after restore failure",
                live_path.display()
            )
        })?;
        #[cfg(unix)]
        sync_directory(live_path.parent().context("missing rollback parent")?)?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_tor_permissions(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    for entry in WalkDir::new(path).follow_links(false) {
        let entry = entry?;
        let mode = if entry.file_type().is_dir() {
            0o700
        } else {
            0o600
        };
        fs::set_permissions(entry.path(), fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
