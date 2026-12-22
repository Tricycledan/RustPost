//! Format-1 rehearsal and install share the same component and destination decisions.

use super::*;
use crate::runtime::layout::{disjoint, resolved};

const ONION: &str = "tor/onion-service";

pub(super) struct RestoreRoot {
    pub relative: &'static str,
    pub staged: PathBuf,
    pub live: PathBuf,
    kind: ManifestEntryKind,
}

pub(super) struct RestorePlan {
    // Keep the validated sources alive until the last install or rollback.
    _stage: tempfile::TempDir,
    pub roots: Vec<RestoreRoot>,
    pub components: OptionalComponents,
    pub safety: RuntimePaths,
    pub report: VerificationReport,
}

/// Only the data root, external settings file and relative settings overrides
/// survive a normal restart. Reject a caller-supplied layout that would not.
pub(super) fn preflight(paths: &RuntimePaths) -> anyhow::Result<bool> {
    let expected = RuntimePaths::from_data_dir(paths.data_dir.clone());
    anyhow::ensure!(
        paths.tmp_dir == expected.tmp_dir
            && paths.database_path == expected.database_path
            && paths.db_dir == expected.db_dir
            && paths.uploads_originals == expected.uploads_originals
            && paths.uploads_images == expected.uploads_images
            && paths.uploads_videos == expected.uploads_videos
            && paths.uploads_thumbs == expected.uploads_thumbs
            && paths.assets_dir == expected.assets_dir,
        "restore destinations must match the runtime layout under --data-dir"
    );
    if paths.data_dir.try_exists()? {
        crate::runtime::layout::require_current(paths)?;
    }
    check_kind(&paths.tmp_dir, ManifestEntryKind::Directory)
}

fn existing_directory(mut path: &Path) -> anyhow::Result<&Path> {
    while !path.try_exists()? {
        path = path.parent().context("missing restore parent")?;
    }
    Ok(path)
}

impl RestorePlan {
    pub(super) fn rehearse(
        paths: &RuntimePaths,
        archive: &Path,
        include_tor_keys: bool,
    ) -> anyhow::Result<Self> {
        let storage = existing_directory(&paths.data_dir)?;
        if storage == paths.data_dir {
            crate::runtime::layout::require_current(paths)?;
        }
        anyhow::ensure!(
            check_kind(archive, ManifestEntryKind::File)?,
            "archive missing"
        );
        let current = if check_kind(&paths.settings_path, ManifestEntryKind::File)? {
            Settings::load(&paths.settings_path)?
        } else {
            Settings::default()
        };
        current.validate()?;
        let size = fs::metadata(archive)?.len();
        crate::storage_limits::ensure_headroom(
            storage,
            current.storage.min_free_bytes,
            size.saturating_mul(2),
        )?;
        let stage = crate::runtime::layout::private_directory(storage, "rustpost-restore-")?;
        let dir = stage.path();
        let staged = extract_archive_to_stage(archive, dir, include_tor_keys)
            .context("backup archive failed validation")?;
        let settings = validate_staged_backup(dir, &staged, include_tor_keys)?;
        let components = optional_components(&staged, include_tor_keys)?;
        let destination = paths
            .clone()
            .with_tor_data_dir(&settings.tor.data_dir)
            .with_backup_dir(&settings.backup.backup_dir);
        let mut safety = paths
            .clone()
            .with_tor_data_dir(&current.tor.data_dir)
            .with_backup_dir(&current.backup.backup_dir);
        validate_destinations(&safety, &destination)?;
        if components.tor_keys {
            anyhow::ensure!(
                safety.tor_dir == destination.tor_dir
                    || !nonempty(&destination.tor_onion_service_dir)?,
                "the archive selects a different, populated Tor directory; configure that destination explicitly before restoring"
            );
            // Capture the exact path being replaced, including on a new host.
            safety
                .tor_onion_service_dir
                .clone_from(&destination.tor_onion_service_dir);
        } else if (safety.tor_dir != destination.tor_dir
            || current.tor.onion_service_name != settings.tor.onion_service_name)
            && (nonempty(&safety.tor_onion_service_dir)?
                || nonempty(&destination.tor_onion_service_dir)?)
        {
            anyhow::bail!(
                "restored Tor directory or service name would switch an existing onion identity without consent; match the local and archived Tor settings first"
            );
        }
        let roots = replacement_roots(dir, &destination, components);
        validate_roots(&roots, archive, storage)?;
        let database = dir.join("db/rustpost.sqlite3");
        rewrite_restored_media_paths(&database, &destination)?;
        let entries = &staged.manifest.components;
        let report = VerificationReport {
            files: entries
                .iter()
                .filter(|e| e.kind == ManifestEntryKind::File)
                .count(),
            bytes: entries
                .iter()
                .map(|e| e.size)
                .fold(0_u64, u64::saturating_add),
            schema_version: database_schema_version(&database)?,
            tor_keys_checked: components.tor_keys,
            assets_checked: components.assets,
        };
        Ok(Self {
            _stage: stage,
            roots,
            components,
            safety,
            report,
        })
    }

    pub(super) fn recheck(&self, archive: &Path) -> anyhow::Result<()> {
        validate_roots(&self.roots, archive, &self.safety.data_dir)
    }
}

fn optional_components(staged: &StagedBackup, consent: bool) -> anyhow::Result<OptionalComponents> {
    let mut tor_files = false;
    for (path, entry) in &staged.entries {
        if matches!(path.as_str(), "db" | "uploads" | "assets" | "tor" | ONION) {
            anyhow::ensure!(
                entry.kind == ManifestEntryKind::Directory,
                "{path} must be a directory"
            );
        }
        if path.starts_with("assets/") {
            anyhow::ensure!(staged.entries.contains_key("assets"), "missing assets root");
        }
        if path == "tor" || path.starts_with("tor/") {
            anyhow::ensure!(
                staged.manifest.tor_keys_included,
                "undeclared Tor component"
            );
            tor_files |= entry.kind == ManifestEntryKind::File;
        }
    }
    if staged.manifest.tor_keys_included {
        anyhow::ensure!(
            consent && staged.entries.contains_key(ONION),
            "missing or unapproved Tor identity root"
        );
    }
    Ok(OptionalComponents {
        assets: staged.entries.contains_key("assets"),
        // An empty identity directory is a normal backup of a site without Tor.
        tor_keys: tor_files,
    })
}

fn replacement_roots(
    stage: &Path,
    paths: &RuntimePaths,
    components: OptionalComponents,
) -> Vec<RestoreRoot> {
    let mut roots = vec![
        ("settings.toml", &paths.settings_path),
        ("db", &paths.db_dir),
    ];
    roots.extend(components.directories(paths));
    roots
        .into_iter()
        .map(|(relative, live)| RestoreRoot {
            relative,
            staged: stage.join(relative),
            live: live.clone(),
            kind: if relative == "settings.toml" {
                ManifestEntryKind::File
            } else {
                ManifestEntryKind::Directory
            },
        })
        .collect()
}

fn check_kind(path: &Path, kind: ManifestEntryKind) -> anyhow::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let valid = match kind {
                ManifestEntryKind::Directory => meta.is_dir(),
                ManifestEntryKind::File => meta.is_file(),
            };
            anyhow::ensure!(valid, "unexpected file type at {}", path.display());
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

fn nonempty(path: &Path) -> anyhow::Result<bool> {
    Ok(check_kind(path, ManifestEntryKind::Directory)?
        && fs::read_dir(path)?.next().transpose()?.is_some())
}

fn validate_destinations(current: &RuntimePaths, next: &RuntimePaths) -> anyhow::Result<()> {
    crate::runtime::layout::validate_setup_paths(current)?;
    crate::runtime::layout::validate_setup_paths(next)?;
    let base = &current.data_dir;
    let settings = resolved(&current.settings_path)?;
    if current.tor_dir != next.tor_dir {
        disjoint(&resolved(&current.tor_dir)?, &resolved(&next.tor_dir)?)?;
    }
    let protected = [
        "db",
        "uploads",
        "assets",
        "tmp",
        "logs",
        "state",
        "server-runtime.lock",
        "snapshot-coordination.lock",
        "app.sqlite3",
        "app.sqlite3-wal",
        "app.sqlite3-shm",
        "app.sqlite3-journal",
        ".rustpost-sqlite-relocation",
    ];
    let fixed = protected
        .iter()
        .map(|name| resolved(&base.join(name)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for path in &fixed {
        disjoint(&settings, path)?;
    }
    for path in [
        &current.backups_dir,
        &next.backups_dir,
        &current.tor_dir,
        &next.tor_dir,
    ] {
        for dir in path.ancestors().take_while(|p| *p != base) {
            check_kind(dir, ManifestEntryKind::Directory)?;
        }
        let candidate = resolved(path)?;
        disjoint(&candidate, &settings)?;
        for fixed_path in &fixed {
            disjoint(&candidate, fixed_path)?;
        }
    }
    for tor in [&current.tor_dir, &next.tor_dir] {
        for backups in [&current.backups_dir, &next.backups_dir] {
            disjoint(&resolved(tor)?, &resolved(backups)?)?;
        }
    }
    for dir in [
        base.join("uploads"),
        current.tmp_dir.clone(),
        current.tor_onion_service_dir.clone(),
        next.tor_onion_service_dir.clone(),
    ] {
        check_kind(&dir, ManifestEntryKind::Directory)?;
    }
    Ok(())
}

fn validate_roots(roots: &[RestoreRoot], archive: &Path, base: &Path) -> anyhow::Result<()> {
    let incoming = resolved(archive)?;
    let supplied = std::path::absolute(archive)?;
    let mut destinations = Vec::<PathBuf>::new();
    for root in roots {
        anyhow::ensure!(
            check_kind(&root.staged, root.kind)?,
            "missing staged {}",
            root.relative
        );
        check_kind(&root.live, root.kind)?;
        let live = resolved(&root.live)?;
        disjoint(&live, &incoming)?;
        disjoint(&std::path::absolute(&root.live)?, &supplied)?;
        for previous in &destinations {
            disjoint(previous, &live)?;
        }
        check_volume(base, &live)?;
        destinations.push(live);
    }
    Ok(())
}

fn check_volume(base: &Path, live: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let parent = existing_directory(live)?;
        anyhow::ensure!(
            fs::metadata(base)?.dev() == fs::metadata(parent)?.dev(),
            "restore destination {} must be on the data filesystem",
            live.display()
        );
    }
    #[cfg(windows)]
    anyhow::ensure!(
        base.canonicalize()?.components().next() == live.components().next(),
        "restore destination {} must be on the data volume",
        live.display()
    );
    Ok(())
}
