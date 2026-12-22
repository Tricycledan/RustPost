use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Context as _;
use tracing::warn;

pub use crate::config::RuntimePaths;
pub(crate) mod layout;

/// Number of in-flight operations that stage files under the runtime temp
/// directory (media uploads, account archive export/import, restore uploads).
/// File cleanup is skipped while any operation is active so a slow but healthy
/// operation can never have its staging directory removed underneath it.
static ACTIVE_TEMP_OPERATIONS: AtomicUsize = AtomicUsize::new(0);

// Register the generated destination before the writer can publish it. A
// slow response then protects just that path, even from an already-running
// sweep. Process exit clears these reservations for normal crash recovery.
fn active_exports() -> MutexGuard<'static, BTreeSet<Arc<Path>>> {
    static ACTIVE_EXPORTS: Mutex<BTreeSet<Arc<Path>>> = Mutex::new(BTreeSet::new());
    ACTIVE_EXPORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct ExportGuard(Arc<Path>);

impl ExportGuard {
    pub(crate) fn reserve(path: &Path) -> std::io::Result<Self> {
        let path = Arc::<Path>::from(path);
        if !active_exports().insert(Arc::clone(&path)) {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        Ok(Self(path))
    }
}

impl Drop for ExportGuard {
    fn drop(&mut self) {
        active_exports().remove(&self.0);
    }
}

pub(crate) fn export_active(path: &Path) -> bool {
    active_exports().contains(path)
}

/// Maximum directory entries inspected in one cleanup pass. Cleanup is
/// opportunistic; bounding each pass keeps a pathological temp directory from
/// stalling the maintenance scheduler.
const MAX_CLEANUP_SCAN_ENTRIES: usize = 10_000;

/// Marks one long-running operation that stages files under
/// [`RuntimePaths::tmp_dir`]. The guard must live for the whole operation.
#[must_use]
pub struct TempOperationGuard {
    _private: (),
}

/// Begins a temp-staging operation. See [`TempOperationGuard`].
pub fn begin_temp_operation() -> TempOperationGuard {
    ACTIVE_TEMP_OPERATIONS.fetch_add(1, Ordering::SeqCst);
    TempOperationGuard { _private: () }
}

impl Drop for TempOperationGuard {
    fn drop(&mut self) {
        ACTIVE_TEMP_OPERATIONS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether any operation is currently staging files under `tmp_dir`.
#[must_use]
pub fn temp_operations_active() -> bool {
    ACTIVE_TEMP_OPERATIONS.load(Ordering::SeqCst) > 0
}

impl RuntimePaths {
    /// Removes leftover upload staging files, abandoned restore uploads, and
    /// staged account export/import archives older than `max_age`. Called with
    /// a grace period during startup and while running.
    ///
    /// Safety properties:
    /// * Skips the pass during staging. Once an account export is ready to
    ///   download, only that export is protected until its body is released.
    /// * Only entries directly inside `tmp_dir` or `tmp_uploads` matching known
    ///   staging prefixes are candidates; symlinks are unlinked, never
    ///   followed, and directories are removed only with `remove_dir_all`
    ///   after confirming they are not symlinks.
    /// * Each pass inspects at most `MAX_CLEANUP_SCAN_ENTRIES` entries.
    ///
    /// # Errors
    /// Returns an error if the staging directories cannot be enumerated.
    pub fn cleanup_stale_temp_files(&self, max_age: std::time::Duration) -> anyhow::Result<usize> {
        if temp_operations_active() {
            tracing::debug!("skipping temp cleanup while a staged operation is active");
            return Ok(0);
        }
        let mut removed = 0usize;
        let mut scanned = 0usize;
        for directory in [&self.tmp_dir, &self.tmp_uploads] {
            if fs::symlink_metadata(directory)
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                continue;
            }
            let entries = match fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("failed to read temp directory {}", self.tmp_dir.display())
                    });
                }
            };
            for entry in entries {
                if scanned >= MAX_CLEANUP_SCAN_ENTRIES {
                    tracing::warn!(
                        limit = MAX_CLEANUP_SCAN_ENTRIES,
                        "temp cleanup stopped early; too many entries in the runtime temp directory"
                    );
                    return Ok(removed);
                }
                scanned += 1;
                let entry = entry?;
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let is_export = name.starts_with(crate::portability::EXPORT_TMP_PREFIX);
                let is_staging_name = name.ends_with(".upload")
                    || Path::new(name)
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("tmp"))
                    || name.starts_with("restore-upload-")
                    || is_export
                    || name.starts_with(crate::portability::IMPORT_TMP_PREFIX);
                if !is_staging_name {
                    continue;
                }
                // Use `symlink_metadata` so a symlink is treated as a link (never
                // followed) and only real directories are recursively removed.
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let is_symlink = metadata.file_type().is_symlink();
                if !is_symlink && !metadata.is_file() && !metadata.is_dir() {
                    continue;
                }
                let stale = metadata
                    .modified()
                    .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= max_age));
                if !stale || (is_export && export_active(&path)) {
                    continue;
                }
                let removed_entry = if is_symlink || metadata.is_file() {
                    fs::remove_file(&path).is_ok()
                } else {
                    fs::remove_dir_all(&path).is_ok()
                };
                if removed_entry {
                    removed += 1;
                } else {
                    tracing::warn!(path = %path.display(), "failed to remove stale temp entry");
                }
            }
        }
        Ok(removed)
    }
}

/// Acquires the lifetime lease held by the HTTP server, or an offline restore.
/// OS locks release on process termination; the persistent file is never removed.
pub(crate) fn acquire_server_lease(paths: &RuntimePaths) -> anyhow::Result<fs::File> {
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(paths.data_dir.join("server-runtime.lock"))?;
    lease
        .try_lock()
        .context("RustPost is already running for this data directory")?;
    Ok(lease)
}

/// Refuses to open a partially restored runtime after interruption. The
/// rollback directory contains unique originals and must never be temp-cleaned.
pub(crate) fn check_restore_recovery(paths: &RuntimePaths) -> anyhow::Result<()> {
    for entry in fs::read_dir(&paths.data_dir)? {
        let entry = entry?;
        anyhow::ensure!(
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".rustpost-restore-rollback-"),
            "interrupted restore requires operator recovery from {}; consult the backup recovery guide before starting or restoring",
            entry.path().display()
        );
    }
    Ok(())
}

/// An acquired lock whose descriptor may briefly be inherited during a spawn.
pub(crate) struct FileLease(fs::File);

impl FileLease {
    pub(crate) const fn from_locked(file: fs::File) -> Self {
        Self(file)
    }
}

impl Drop for FileLease {
    fn drop(&mut self) {
        // Explicit unlock releases Unix flock even if a child has inherited the
        // descriptor and has yet to close it on exec.
        if let Err(error) = self.0.unlock() {
            warn!(%error, "could not release runtime file lock");
        }
    }
}

/// Shared request/maintenance lease; a snapshot holds the exclusive lease.
pub(crate) fn snapshot_lease(paths: &RuntimePaths, exclusive: bool) -> anyhow::Result<FileLease> {
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(paths.data_dir.join("snapshot-coordination.lock"))?;
    if exclusive {
        lease.try_lock()?;
    } else {
        lease.try_lock_shared()?;
    }
    Ok(FileLease::from_locked(lease))
}

#[cfg(all(test, unix))]
mod tests {
    use super::FileLease;

    #[test]
    fn lease_unlocks_while_a_duplicate_descriptor_is_open() -> anyhow::Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let owner = file.reopen()?;
        owner.try_lock()?;
        let inherited = owner.try_clone()?;
        let lease = FileLease::from_locked(owner);
        let contender = file.reopen()?;
        assert!(matches!(
            contender.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));

        drop(lease);
        contender.try_lock()?;
        drop(inherited);
        Ok(())
    }
}
