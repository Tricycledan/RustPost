//! The legacy SQLite set has exactly one offline writer. The synced inventory
//! stays in place until every member is in db/ and both directories are synced.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

use super::{
    FileLease, RuntimePaths, acquire_server_lease, check_restore_recovery, snapshot_lease,
};
use crate::backup::backup_coordination_lock;

const RECORD: &str = ".rustpost-sqlite-relocation";
const RECOVERY: &str = "database layout conflict: stop all instance processes and recover one matching SQLite database, WAL and SHM set before retrying (see docs/runtime-data.md)";

// Publish the main file last. The names in an on-disk record never select paths.
fn members(paths: &RuntimePaths) -> [(PathBuf, PathBuf); 3] {
    ["-wal", "-shm", ""].map(|suffix| {
        (
            paths.data_dir.join(format!("app.sqlite3{suffix}")),
            paths.db_dir.join(format!("rustpost.sqlite3{suffix}")),
        )
    })
}

// Canonicalize the existing prefix even when the last directories do not
// exist. This catches aliases through an external --config parent.
pub fn resolved(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let existing = absolute
        .ancestors()
        .find_map(|p| match fs::symlink_metadata(p) {
            Ok(_) => Some(Ok(p)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(error)),
        })
        .context("cannot resolve storage path")??;
    let mut canonical = existing.canonicalize()?;
    if existing != absolute {
        canonical.push(absolute.strip_prefix(existing)?);
    }
    anyhow::ensure!(
        !canonical.components().any(|c| c == Component::ParentDir),
        "ambiguous storage path {}",
        path.display()
    );
    Ok(canonical)
}

pub fn disjoint(left: &Path, right: &Path) -> anyhow::Result<()> {
    // Missing descendants cannot be canonicalized for case on these hosts.
    #[cfg(any(windows, target_os = "macos"))]
    let (left, right) = (
        PathBuf::from(left.to_string_lossy().to_lowercase()),
        PathBuf::from(right.to_string_lossy().to_lowercase()),
    );
    anyhow::ensure!(
        !left.starts_with(right.as_os_str()) && !right.starts_with(left.as_os_str()),
        "storage paths overlap: {} and {}. Use separate settings, storage and archive paths",
        left.display(),
        right.display()
    );
    Ok(())
}

pub fn validate_setup_paths(paths: &RuntimePaths) -> anyhow::Result<()> {
    let root = resolved(&paths.data_dir)?;
    for candidate in [&paths.settings_path, &paths.tor_dir, &paths.backups_dir] {
        let path = resolved(candidate)?;
        if let Ok(relative) = path.strip_prefix(&root)
            && let Some(name) = relative.components().next()
        {
            let name = name.as_os_str().to_string_lossy().to_ascii_lowercase();
            anyhow::ensure!(
                !name.starts_with(".rustpost-restore-rollback-"),
                "path reserved for restore recovery"
            );
        }
        for name in [
            "app.sqlite3",
            "app.sqlite3-shm",
            "app.sqlite3-wal",
            "app.sqlite3-journal",
            RECORD,
            "db/rustpost.sqlite3",
            "db/rustpost.sqlite3-wal",
            "db/rustpost.sqlite3-shm",
            "db/rustpost.sqlite3-journal",
        ] {
            disjoint(&path, &root.join(name))?;
        }
    }
    Ok(())
}

fn present(path: &Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(meta.is_file(), "{} is not a regular file", path.display());
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Current,
    Legacy,
    Interrupted,
}

fn inspect(paths: &RuntimePaths) -> anyhow::Result<Layout> {
    check_restore_recovery(paths)?;
    match fs::symlink_metadata(&paths.db_dir) {
        Ok(meta) => anyhow::ensure!(
            meta.is_dir(),
            "{} must be a directory",
            paths.db_dir.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let journal = paths.data_dir.join("app.sqlite3-journal");
    anyhow::ensure!(!present(&journal)?, "{RECOVERY}: {}", journal.display());
    let current_journal = present(&paths.database_sidecar_path("journal"))?;
    if present(&paths.data_dir.join(RECORD))? {
        anyhow::ensure!(!current_journal, "{RECOVERY}: unexpected SQLite journal");
        return Ok(Layout::Interrupted);
    }
    let mut old = [false; 3];
    let mut new = [false; 3];
    for (i, (source, target)) in members(paths).iter().enumerate() {
        old[i] = present(source)?;
        new[i] = present(target)?;
    }
    if old[2] && !new.contains(&true) && !current_journal {
        return Ok(Layout::Legacy);
    }
    anyhow::ensure!(
        !old.contains(&true) && (new[2] || (!new.contains(&true) && !current_journal)),
        "{RECOVERY} in {}",
        paths.data_dir.display()
    );
    Ok(Layout::Current)
}

/// Checks of older instances must not create a lock file. A private copy
/// and a second layout inspection protect the first run without a lock.
pub fn inspection_lease(paths: &RuntimePaths) -> anyhow::Result<Option<FileLease>> {
    match File::open(paths.data_dir.join("snapshot-coordination.lock")) {
        Ok(file) => {
            file.try_lock_shared()
                .context("instance storage is in use")?;
            Ok(Some(FileLease::from_locked(file)))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn private_directory(parent: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

/// SQLite may create sidecars even on a read-only open. Work on a private
/// main/WAL pair and let SQLite rebuild its shared-memory index there.
pub fn inspection_copy(paths: &RuntimePaths, directory: &Path) -> anyhow::Result<PathBuf> {
    let layout = inspect_only(paths)?;
    let destination = directory.join("check.sqlite3");
    for suffix in ["", "-wal", "-journal"] {
        let source = if layout == Layout::Legacy {
            paths.data_dir.join(format!("app.sqlite3{suffix}"))
        } else {
            paths.db_dir.join(format!("rustpost.sqlite3{suffix}"))
        };
        if suffix.is_empty() || present(&source)? {
            fs::copy(&source, directory.join(format!("check.sqlite3{suffix}")))?;
        }
    }
    anyhow::ensure!(
        inspect_only(paths)? == layout,
        "database layout changed, retry inspection"
    );
    Ok(destination)
}

pub fn inspect_only(paths: &RuntimePaths) -> anyhow::Result<Layout> {
    let layout = inspect(paths)?;
    anyhow::ensure!(
        layout != Layout::Interrupted,
        "interrupted SQLite relocation in {}: stop RustPost and run init with the same data directory and settings to resume",
        paths.data_dir.display()
    );
    Ok(layout)
}

pub fn require_current(paths: &RuntimePaths) -> anyhow::Result<()> {
    anyhow::ensure!(
        inspect_only(paths)? == Layout::Current,
        "legacy database: stop RustPost and run init with the same data directory and settings before this operation"
    );
    Ok(())
}

/// Hold ownership across settings validation, directory setup and the entire
/// transition. Normal setup can still run beside a server or another CLI user.
pub fn setup(
    paths: RuntimePaths,
    after_move: impl FnMut(usize) -> anyhow::Result<()>,
) -> anyhow::Result<crate::config::Config> {
    paths.ensure_data_dir()?;
    let layout = inspect(&paths)?;
    let offline = layout != Layout::Current;
    let _owners = if offline {
        let server = acquire_server_lease(&paths)?;
        fs::create_dir_all(&paths.tmp_dir)?;
        let backup = FileLease::from_locked(backup_coordination_lock(&paths)?);
        Some((server, backup))
    } else {
        None
    };
    let _snapshot = snapshot_lease(&paths, offline).context("instance storage is in use")?;
    anyhow::ensure!(
        layout == inspect(&paths)?,
        "database layout changed, retry setup"
    );
    let config = crate::config::Config::read_or_default(paths)?;
    validate_setup_paths(&config.paths)?;
    config.paths.ensure()?;
    crate::config::write_default_if_missing(&config.paths.settings_path)?;
    anyhow::ensure!(
        inspect(&config.paths)? == layout,
        "database layout changed during setup"
    );
    if offline {
        relocate(&config.paths, layout, after_move)
            .with_context(|| format!("{RECOVERY} in {}", config.paths.data_dir.display()))?;
    }
    Ok(config)
}

fn fingerprint(path: &Path) -> anyhow::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut file = File::open(path)?;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..count]);
    }
}

fn sync_dirs(paths: &RuntimePaths) -> anyhow::Result<()> {
    #[cfg(unix)]
    for dir in [&paths.db_dir, &paths.data_dir] {
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = paths;
    Ok(())
}

fn relocate(
    paths: &RuntimePaths,
    layout: Layout,
    mut after_move: impl FnMut(usize) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let record = paths.data_dir.join(RECORD);
    let files = members(paths);
    let mut inventory = [None, None, None];
    let mut pending = Vec::new();
    for (i, (source, target)) in files.iter().enumerate() {
        match (present(source)?, present(target)?) {
            (true, false) => {
                pending.push((i, source, target));
                inventory[i] = Some(fingerprint(source)?);
            }
            (false, true) if layout == Layout::Interrupted && pending.is_empty() => {
                inventory[i] = Some(fingerprint(target)?);
            }
            (false, false) if i != 2 => {}
            _ => anyhow::bail!(
                "unexpected SQLite member at {} or {}",
                source.display(),
                target.display()
            ),
        }
    }
    let expected = serde_json::to_vec(&inventory)?;
    if layout == Layout::Interrupted {
        anyhow::ensure!(
            fs::metadata(&record)?.len() == u64::try_from(expected.len())?
                && fs::read(&record)? == expected,
            "SQLite files do not match {}",
            record.display()
        );
    } else {
        let mut file = File::create_new(&record)?;
        file.write_all(&expected)?;
        file.sync_all()?;
        sync_dirs(paths)?;
    }
    for (index, source, target) in pending {
        anyhow::ensure!(!present(target)?, "unexpected file {}", target.display());
        fs::rename(source, target)
            .with_context(|| format!("cannot move {} to {}", source.display(), target.display()))?;
        after_move(index)?;
    }
    sync_dirs(paths)?;
    fs::remove_file(record)?;
    sync_dirs(paths)
}

#[cfg(test)]
mod tests;
