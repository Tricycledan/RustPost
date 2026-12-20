//! Per-instance storage layout and existing legacy SQLite migration.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use tracing::{info, warn};

#[derive(Debug, Clone)]
pub struct RuntimePaths {
    pub data_dir: PathBuf,
    pub settings_path: PathBuf,
    pub db_dir: PathBuf,
    pub database_path: PathBuf,
    pub uploads_originals: PathBuf,
    pub uploads_images: PathBuf,
    pub uploads_videos: PathBuf,
    pub uploads_thumbs: PathBuf,
    pub assets_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub tmp_uploads: PathBuf,
    pub backups_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub tor_dir: PathBuf,
    pub tor_onion_service_dir: PathBuf,
}

impl RuntimePaths {
    pub fn discover(configured_data_dir: Option<&Path>) -> anyhow::Result<Self> {
        let data_dir = match configured_data_dir {
            Some(path) => path.to_path_buf(),
            None => exe_dir()?.join("rustpost-data"),
        };
        let data_dir = if data_dir.is_absolute() {
            data_dir
        } else {
            env::current_dir()?.join(data_dir)
        };
        Ok(Self::from_data_dir(data_dir))
    }

    #[must_use]
    pub fn from_data_dir(data_dir: PathBuf) -> Self {
        let db_dir = data_dir.join("db");
        let uploads_dir = data_dir.join("uploads");
        let assets_dir = data_dir.join("assets");
        let tmp_dir = data_dir.join("tmp");
        Self {
            settings_path: data_dir.join("settings.toml"),
            database_path: db_dir.join("rustpost.sqlite3"),
            db_dir,
            uploads_originals: uploads_dir.join("originals"),
            uploads_images: uploads_dir.join("images"),
            uploads_videos: uploads_dir.join("videos"),
            uploads_thumbs: uploads_dir.join("thumbs"),
            assets_dir,
            tmp_uploads: tmp_dir.join("uploads"),
            tmp_dir,
            backups_dir: data_dir.join("backups"),
            logs_dir: data_dir.join("logs"),
            tor_dir: data_dir.join("tor"),
            tor_onion_service_dir: data_dir.join("tor/onion-service"),
            data_dir,
        }
    }

    #[must_use]
    pub fn with_tor_data_dir(mut self, tor_data_dir: &str) -> Self {
        self.tor_dir = self.data_dir.join(tor_data_dir);
        self.tor_onion_service_dir = self.tor_dir.join("onion-service");
        self
    }

    #[must_use]
    pub fn with_backup_dir(mut self, backup_dir: &str) -> Self {
        self.backups_dir = self.data_dir.join(backup_dir);
        self
    }

    pub fn ensure(&self) -> anyhow::Result<()> {
        for path in [
            &self.data_dir,
            &self.db_dir,
            &self.uploads_originals,
            &self.uploads_images,
            &self.uploads_videos,
            &self.uploads_thumbs,
            &self.assets_dir,
            &self.tmp_dir,
            &self.tmp_uploads,
            &self.backups_dir,
            &self.logs_dir,
            &self.tor_dir,
            &self.tor_onion_service_dir,
        ] {
            fs::create_dir_all(path).with_context(|| {
                format!("failed to create runtime directory {}", path.display())
            })?;
        }
        self.migrate_legacy_database_layout()?;
        #[cfg(unix)]
        {
            restrict_dir(&self.data_dir)?;
            restrict_dir(&self.backups_dir)?;
            restrict_dir(&self.tor_dir)?;
            restrict_dir(&self.tor_onion_service_dir)?;
        }
        Ok(())
    }

    /// Original durable journals remain readable here after the transition to `SQLite`.
    pub(crate) fn media_deletion_state_dir(&self) -> PathBuf {
        self.data_dir.join("state").join("media-deletion")
    }

    #[must_use]
    pub fn staged_upload_path(&self, id: &str) -> PathBuf {
        self.tmp_uploads.join(format!("{id}.upload"))
    }

    fn migrate_legacy_database_layout(&self) -> anyhow::Result<()> {
        let legacy_database = self.legacy_database_path();
        if legacy_database.exists() && self.database_path.exists() {
            anyhow::bail!(
                "database layout conflict: both legacy database {} and new database {} exist; move one aside before starting RustPost",
                legacy_database.display(),
                self.database_path.display()
            );
        }
        if legacy_database.exists() {
            self.ensure_no_legacy_sidecar_conflict("wal")?;
            self.ensure_no_legacy_sidecar_conflict("shm")?;
            fs::rename(&legacy_database, &self.database_path).with_context(|| {
                format!(
                    "failed to migrate database from {} to {}",
                    legacy_database.display(),
                    self.database_path.display()
                )
            })?;
            info!(target: "rustpost::runtime",
                from = %legacy_database.display(),
                to = %self.database_path.display(),
                "migrated RustPost database into db directory"
            );
            self.migrate_legacy_database_sidecar("wal")?;
            self.migrate_legacy_database_sidecar("shm")?;
        } else {
            self.warn_about_orphaned_legacy_sidecar("wal");
            self.warn_about_orphaned_legacy_sidecar("shm");
        }
        Ok(())
    }

    fn ensure_no_legacy_sidecar_conflict(&self, suffix: &str) -> anyhow::Result<()> {
        let old = self.legacy_database_sidecar_path(suffix);
        let new = self.database_sidecar_path(suffix);
        if old.exists() && new.exists() {
            anyhow::bail!(
                "database layout conflict: both legacy SQLite sidecar {} and new SQLite sidecar {} exist; move one aside before starting RustPost",
                old.display(),
                new.display()
            );
        }
        Ok(())
    }

    fn migrate_legacy_database_sidecar(&self, suffix: &str) -> anyhow::Result<()> {
        let old = self.legacy_database_sidecar_path(suffix);
        if !old.exists() {
            return Ok(());
        }
        let new = self.database_sidecar_path(suffix);
        fs::rename(&old, &new).with_context(|| {
            format!(
                "failed to migrate SQLite sidecar from {} to {}",
                old.display(),
                new.display()
            )
        })?;
        info!(target: "rustpost::runtime",
            from = %old.display(),
            to = %new.display(),
            "migrated RustPost SQLite sidecar into db directory"
        );
        Ok(())
    }

    fn warn_about_orphaned_legacy_sidecar(&self, suffix: &str) {
        let old = self.legacy_database_sidecar_path(suffix);
        if old.exists() {
            warn!(target: "rustpost::runtime",
                path = %old.display(),
                "legacy SQLite sidecar exists without legacy database; left in place for operator review"
            );
        }
    }

    fn legacy_database_path(&self) -> PathBuf {
        self.data_dir.join("app.sqlite3")
    }

    fn legacy_database_sidecar_path(&self, suffix: &str) -> PathBuf {
        self.data_dir.join(format!("app.sqlite3-{suffix}"))
    }

    pub fn database_sidecar_path(&self, suffix: &str) -> PathBuf {
        self.db_dir.join(format!("rustpost.sqlite3-{suffix}"))
    }
}

#[cfg(unix)]
fn restrict_dir(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn exe_dir() -> anyhow::Result<PathBuf> {
    let exe = env::current_exe()?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow::anyhow!("cannot resolve executable directory"))
}
