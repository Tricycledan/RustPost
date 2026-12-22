use super::*;
use crate::config::{Config, Settings};
use rusqlite::Connection;

fn legacy_with_wal(root: &Path) -> anyhow::Result<RuntimePaths> {
    let paths = RuntimePaths::from_data_dir(root.join("instance"));
    fs::create_dir(&paths.data_dir)?;
    let conn = Connection::open(root.join("source"))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         CREATE TABLE witness(value TEXT);
         PRAGMA wal_checkpoint(TRUNCATE);
         INSERT INTO witness VALUES('committed in WAL');",
    )?;
    // Freeze the idle set before SQLite can checkpoint on last close.
    for (suffix, (source, _)) in ["-wal", "-shm", ""].iter().zip(members(&paths)) {
        fs::copy(root.join(format!("source{suffix}")), source)?;
    }
    fs::copy(paths.data_dir.join("app.sqlite3"), root.join("main-only"))?;
    assert_eq!(
        Connection::open(root.join("main-only"))?.query_row(
            "SELECT count(*) FROM witness",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        0
    );
    Ok(paths)
}

#[test]
fn restart_after_each_sqlite_move_recovers_wal() -> anyhow::Result<()> {
    const CHILD: &str = "RUSTPOST_TEST_SQLITE_MOVE";
    if let Ok(index) = std::env::var(CHILD) {
        let boundary = index.parse::<usize>()?;
        let paths = RuntimePaths::from_data_dir(std::env::current_dir()?.join("instance"));
        setup(paths, |moved| {
            if moved == boundary {
                #[expect(
                    clippy::exit,
                    reason = "interrupt the child between renames without cleanup"
                )]
                std::process::exit(42);
            }
            Ok(())
        })?;
        anyhow::bail!("test did not reach move boundary");
    }

    for boundary in 0..3 {
        let dir = tempfile::tempdir()?;
        let paths = legacy_with_wal(dir.path())?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "runtime::layout::tests::restart_after_each_sqlite_move_recovers_wal",
            ])
            .current_dir(dir.path())
            .env(CHILD, boundary.to_string())
            .status()?;
        assert_eq!(result.code(), Some(42));
        assert!(paths.data_dir.join(RECORD).is_file());
        assert!(Config::load(Some(&paths.data_dir), None, true).is_err());
        for (i, (source, target)) in members(&paths).iter().enumerate() {
            assert_eq!(source.is_file(), i > boundary);
            assert_eq!(target.is_file(), i <= boundary);
        }
        Config::load(Some(&paths.data_dir), None, false)?;
        require_current(&paths)?;
        let conn = Connection::open(&paths.database_path)?;
        assert_eq!(
            conn.query_row("SELECT value FROM witness", [], |row| row
                .get::<_, String>(0))?,
            "committed in WAL"
        );
    }
    Ok(())
}

#[test]
fn changed_member_blocks_resume_before_another_move() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = legacy_with_wal(dir.path())?;
    assert!(setup(paths.clone(), |_| anyhow::bail!("interrupt")).is_err());
    let wal = paths.database_sidecar_path("wal");
    let original = fs::read(&wal)?;
    fs::write(&wal, b"unexpected")?;
    assert!(Config::load(Some(&paths.data_dir), None, false).is_err());
    assert!(paths.data_dir.join("app.sqlite3-shm").exists());
    assert!(!paths.database_path.exists());
    assert_eq!(fs::read(&wal)?, b"unexpected");
    fs::write(&wal, original)?;
    Config::load(Some(&paths.data_dir), None, false)?;
    Ok(())
}

#[test]
fn setup_preflights_both_layouts_and_recovery() -> anyhow::Result<()> {
    for conflict in [
        "db/rustpost.sqlite3",
        "db/rustpost.sqlite3-wal",
        "db/rustpost.sqlite3-shm",
        "app.sqlite3-journal",
        "settings.toml",
        ".rustpost-restore-rollback-interrupted",
        "app.sqlite3-shm",
        "db",
    ] {
        let dir = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(dir.path().to_owned());
        let main = paths.data_dir.join("app.sqlite3");
        fs::write(&main, b"original")?;
        let path = paths.data_dir.join(conflict);
        if conflict != "db" {
            fs::create_dir(&paths.db_dir)?;
        }
        if conflict == "app.sqlite3-shm" || conflict.starts_with('.') {
            fs::create_dir(&path)?;
        } else {
            fs::write(&path, b"invalid")?;
        }
        for check in [false, true] {
            assert!(
                Config::load(Some(&paths.data_dir), None, check).is_err(),
                "{conflict}"
            );
            assert_eq!(fs::read(&main)?, b"original");
            assert!(path.exists());
            if path.is_file() {
                assert_eq!(fs::read(&path)?, b"invalid");
            }
        }
    }
    Ok(())
}

#[test]
fn fresh_current_and_orphaned_sets() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("new");
    let config = Config::load(Some(&root), None, false)?;
    let paths = config.paths;
    assert!(!paths.database_path.exists());
    for path in [
        paths.database_sidecar_path("wal"),
        root.join("app.sqlite3-shm"),
    ] {
        fs::write(&path, b"orphan")?;
        assert!(Config::load(Some(&root), None, false).is_err());
        assert!(!paths.database_path.exists());
        assert_eq!(fs::read(&path)?, b"orphan");
        fs::remove_file(path)?;
    }
    fs::write(root.join("app.sqlite3"), b"legacy")?;
    Config::load(Some(&root), None, false)?;
    Config::load(Some(&root), None, false)?;
    assert_eq!(fs::read(&paths.database_path)?, b"legacy");
    fs::write(root.join("app.sqlite3-wal"), b"old move")?;
    assert!(Config::load(Some(&root), None, false).is_err());
    assert_eq!(fs::read(root.join("app.sqlite3-wal"))?, b"old move");
    Ok(())
}

#[test]
fn no_relocation_from_ensure_schedule_or_contended_setup() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = legacy_with_wal(dir.path())?;
    paths.ensure()?;
    let mut settings = Settings::default();
    settings.backup.enabled = true;
    settings.backup.automatic_enabled = true;
    fs::write(&paths.settings_path, toml::to_string(&settings)?)?;
    Config::load(Some(&paths.data_dir), None, true)?;
    assert!(crate::backup::run_automatic_backup_if_due(&paths, &settings).is_err());
    for owner in 0..3 {
        let _lease = match owner {
            0 => FileLease::from_locked(acquire_server_lease(&paths)?),
            1 => FileLease::from_locked(backup_coordination_lock(&paths)?),
            _ => snapshot_lease(&paths, false)?,
        };
        assert!(Config::load(Some(&paths.data_dir), None, false).is_err());
        for (source, target) in members(&paths) {
            assert!(source.exists() && !target.exists());
        }
        assert!(!paths.data_dir.join(RECORD).exists());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn unreadable_or_linked_member_prevents_any_move() -> anyhow::Result<()> {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let dir = tempfile::tempdir()?;
    let paths = legacy_with_wal(dir.path())?;
    let wal = paths.data_dir.join("app.sqlite3-wal");
    let original = fs::read(&wal)?;
    fs::set_permissions(&wal, fs::Permissions::from_mode(0o000))?;
    // Root can bypass mode bits. The link refusal below also runs as root.
    if File::open(&wal).is_err() {
        assert!(Config::load(Some(&paths.data_dir), None, false).is_err());
        assert!(!paths.database_path.exists());
    }
    fs::set_permissions(&wal, fs::Permissions::from_mode(0o600))?;
    let target = dir.path().join("outside");
    fs::rename(&wal, &target)?;
    symlink(&target, &wal)?;
    assert!(Config::load(Some(&paths.data_dir), None, false).is_err());
    assert_eq!(fs::read(target)?, original);
    assert!(paths.data_dir.join("app.sqlite3").is_file());
    assert!(!paths.database_path.exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn denied_delete_sharing_preserves_the_interrupted_set() -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    let dir = tempfile::tempdir()?;
    let paths = legacy_with_wal(dir.path())?;
    // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE.
    let hold = File::options()
        .read(true)
        .share_mode(3)
        .open(paths.data_dir.join("app.sqlite3-shm"))?;
    assert!(Config::load(Some(&paths.data_dir), None, false).is_err());
    assert!(paths.database_sidecar_path("wal").is_file());
    assert!(paths.data_dir.join("app.sqlite3-shm").is_file());
    assert!(!paths.database_path.exists());
    assert!(inspect_only(&paths).is_err());
    drop(hold);
    Config::load(Some(&paths.data_dir), None, false)?;
    assert_eq!(
        Connection::open(&paths.database_path)?.query_row(
            "SELECT value FROM witness",
            [],
            |row| row.get::<_, String>(0)
        )?,
        "committed in WAL"
    );
    Ok(())
}
