//! Full restore rehearsal in a disposable directory, without replacing live state.

use super::*;

#[derive(Debug)]
pub struct VerificationReport {
    pub files: usize,
    pub bytes: u64,
    pub schema_version: i64,
    pub tor_keys_checked: bool,
    pub assets_checked: bool,
}

/// Rehearses the offline installation against the requested paths using disposable storage.
///
/// # Errors
/// Returns an error if the archive cannot be staged, the selected destinations conflict or the
/// database rehearsal fails.
pub fn verify_backup(
    paths: &RuntimePaths,
    archive: &Path,
    include_tor_keys: bool,
) -> anyhow::Result<VerificationReport> {
    let _temporary = crate::runtime::begin_temp_operation();
    // Serialize against archive creation, retention and restore, without taking the live snapshot lock.
    let operation = plan::preflight(paths)?
        .then(|| backup_coordination_lock(paths).map(FileLease::from_locked))
        .transpose()?;
    let plan = RestorePlan::rehearse(paths, archive, include_tor_keys)?;
    anyhow::ensure!(
        operation.is_some() || !paths.tmp_dir.try_exists()?,
        "instance initialized during verification, retry"
    );
    Ok(plan.report)
}
