use super::*;
use rusqlite::Connection;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Command;

fn variants(paths: &RuntimePaths) -> [PathBuf; 3] {
    [
        paths.uploads_originals.join("original.png"),
        paths.uploads_images.join("stored.webp"),
        paths.uploads_thumbs.join("thumb.webp"),
    ]
}

fn fixture(paths: &RuntimePaths) -> anyhow::Result<Connection> {
    fs::create_dir(&paths.data_dir)?;
    paths.ensure()?;
    let [original, stored, thumb] = variants(paths);
    for path in [&original, &stored, &thumb] {
        fs::write(path, b"fixture image")?;
    }
    let conn = Connection::open(&paths.database_path)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;")?;
    conn.execute_batch(include_str!("../db/schema/baseline.sql"))?;
    conn.execute_batch(
        "INSERT INTO users(id, username, normalized_username, password_hash)
         VALUES(1, 'owner', 'owner', 'fixture');
         INSERT INTO posts(id,user_id,text) VALUES(1,1,'photo');",
    )?;
    conn.execute(
        "INSERT INTO media(id,owner_user_id,original_filename,original_path,stored_path,thumbnail_path,
         original_public_path,public_path,thumbnail_public_path,mime_type,media_kind,byte_len)
         VALUES(1,1,'original.png',?1,?2,?3,'/uploads/originals/original.png',
         '/uploads/images/stored.webp','/uploads/thumbs/thumb.webp','image/webp','image',13)",
        params![original.to_str(), stored.to_str(), thumb.to_str()],
    )?;
    conn.execute("INSERT INTO post_media VALUES(1,1,0)", [])?;
    Ok(conn)
}

fn legacy_journal(dir: &Path, owner: i64, paths: &[PathBuf]) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let record = dir.join(format!("pending-media-deletion-{owner}-fixture.journal"));
    let mut file = fs::File::create_new(&record)?;
    writeln!(file, "{owner}")?;
    for path in paths {
        writeln!(file, "{}", path.display())?;
    }
    file.sync_all()?;
    Ok(record)
}

fn pending(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM pending_media_cleanup", [], |r| {
        r.get(0)
    })
}

#[test]
fn interrupted_scrub_preserves_committed_media() -> anyhow::Result<()> {
    const CHILD: &str = "RUSTPOST_TEST_INTERRUPT_SCRUB";
    if let Ok(phase) = std::env::var(CHILD) {
        let paths = RuntimePaths::from_data_dir(std::env::current_dir()?.join("instance"));
        let mut conn = fixture(&paths)?;
        let tx = conn.transaction()?;
        let _outcome = scrub_account_rows_in_tx(&tx, 1, &paths)?;
        assert_eq!(pending(&tx)?, 3);
        if phase == "before" {
            // Emulate the old writer that persisted paths before commit.
            legacy_journal(&paths.media_deletion_state_dir(), 1, &variants(&paths))?;
        } else {
            tx.commit()?;
        }
        #[expect(
            clippy::exit,
            reason = "the crash-recovery child must exit without running transaction or cleanup destructors"
        )]
        std::process::exit(42);
    }

    let dir = tempfile::tempdir()?;
    let paths = interrupt(dir.path(), "before")?;
    let mut conn = Connection::open(&paths.database_path)?;
    assert_eq!(pending(&conn)?, 0);
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM users u JOIN posts p ON p.user_id=u.id
         JOIN post_media pm ON p.id=pm.post_id JOIN media m ON m.id=pm.media_id",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(fs::read_dir(paths.media_deletion_state_dir())?.count(), 1);
    let recovered = recover_pending_media_deletions_blocking(&mut conn, &paths)?;
    for path in variants(&paths) {
        assert_eq!(
            fs::read(&path).ok().as_deref(),
            Some(b"fixture image".as_slice()),
            "lost {}",
            path.display()
        );
    }
    assert_eq!(recovered, 0);
    Ok(())
}

fn interrupt(dir: &Path, phase: &str) -> anyhow::Result<RuntimePaths> {
    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "account::interruption_tests::interrupted_scrub_preserves_committed_media",
        ])
        .current_dir(dir)
        .env("RUSTPOST_TEST_INTERRUPT_SCRUB", phase)
        .status()?;
    assert_eq!(child.code(), Some(42));
    Ok(RuntimePaths::from_data_dir(dir.join("instance")))
}

#[test]
fn restart_after_commit_retries_only_committed_intent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = interrupt(dir.path(), "after")?;
    let mut conn = Connection::open(&paths.database_path)?;
    assert_eq!(pending(&conn)?, 3);
    let [original, stored, thumb] = variants(&paths);
    // A different owner acquired the stored variant during the outage.
    conn.execute(
        "INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len)
         VALUES('new-owner.webp',?1,'/uploads/images/stored.webp','image/webp','image',13)",
        [stored.to_str()],
    )?;
    fs::remove_file(&thumb)?;
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        1
    );
    assert!(!original.exists());
    assert_eq!(fs::read(stored)?, b"fixture image");
    assert_eq!(pending(&conn)?, 0);
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    Ok(())
}

#[test]
fn returned_commit_error_rolls_back_account_and_intent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
    let mut conn = fixture(&paths)?;
    conn.execute_batch(
        "CREATE TABLE blocker(owner INTEGER REFERENCES users(id) DEFERRABLE INITIALLY DEFERRED);
         INSERT INTO blocker VALUES(1);",
    )?;
    let tx = conn.transaction()?;
    let _batch = scrub_account_rows_in_tx(&tx, 1, &paths)?;
    assert_eq!(pending(&tx)?, 3);
    assert!(tx.commit().is_err());
    assert_eq!(pending(&conn)?, 0);
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    assert_eq!(
        conn.query_row("SELECT id FROM users", [], |r| r.get::<_, i64>(0))?,
        1
    );
    for path in variants(&paths) {
        assert_eq!(fs::read(path)?, b"fixture image");
    }
    Ok(())
}

#[test]
fn both_journal_locations_require_absent_owner_and_no_live_variant() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
    let mut conn = fixture(&paths)?;
    let orphan = paths.uploads_videos.join("orphan.webm");
    fs::write(&orphan, b"unclaimed")?;
    let owner = legacy_journal(&paths.tmp_dir, 1, std::slice::from_ref(&orphan))?;
    let [original, stored, thumb] = variants(&paths);
    let alias = paths.uploads_images.join("alias.webp");
    fs::write(&alias, b"an alias")?;
    conn.execute(
        "INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len,canonical_media_id)
         VALUES('copy.webp',?1,'/uploads/images/alias.webp','image/webp','image',8,1)",
        [alias.to_str()],
    )?;
    let live = [original, stored, thumb, alias];
    let durable = legacy_journal(&paths.media_deletion_state_dir(), 2, &live)?;
    let legacy = legacy_journal(&paths.tmp_dir, 3, &live)?;
    // Even a failure of the database lookup must leave every file alone.
    conn.execute_batch("ALTER TABLE media RENAME TO unavailable")?;
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    conn.execute_batch("ALTER TABLE unavailable RENAME TO media")?;
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    for path in live.iter().chain([&durable, &legacy, &owner, &orphan]) {
        assert!(path.is_file(), "lost {}", path.display());
    }
    Ok(())
}

#[test]
fn ambiguous_journal_never_partially_unlinks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
    let mut conn = fixture(&paths)?;
    let good = paths.uploads_images.join("orphan.webp");
    let outside = paths.data_dir.join("outside.webp");
    fs::write(&good, b"keep")?;
    fs::write(&outside, b"keep")?;
    let journal = legacy_journal(&paths.tmp_dir, 2, &[good.clone(), outside.clone()])?;
    let malformed = paths.tmp_dir.join("pending-media-deletion-3-bad.journal");
    fs::write(&malformed, format!("4\n{}\n", good.display()))?;
    let traversal = paths.uploads_images.join("../images/orphan.webp");
    let parent = legacy_journal(&paths.tmp_dir, 5, &[traversal])?;
    #[cfg(unix)]
    {
        let link = paths.uploads_images.join("link.webp");
        std::os::unix::fs::symlink(&good, &link)?;
        legacy_journal(&paths.tmp_dir, 6, &[link])?;
        let redirected = paths.data_dir.join("redirected");
        legacy_journal(&redirected, 7, std::slice::from_ref(&good))?;
        fs::create_dir(paths.data_dir.join("state"))?;
        std::os::unix::fs::symlink(redirected, paths.media_deletion_state_dir())?;
        assert!(recover_pending_media_deletions_blocking(&mut conn, &paths).is_err());
    }
    #[cfg(not(unix))]
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    for path in [good, outside, journal, malformed, parent] {
        assert!(path.is_file(), "lost {}", path.display());
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_account_maintenance_promotes_alias_and_keeps_shared_draft() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
    let conn = fixture(&paths)?;
    conn.execute_batch(
        "INSERT INTO users(id,username,normalized_username,password_hash) VALUES(2,'bob','bob','unused');
         INSERT INTO media(id,owner_user_id,original_filename,stored_path,public_path,mime_type,media_kind,byte_len,canonical_media_id)
         SELECT 2,2,'other.webp',stored_path,public_path,mime_type,media_kind,byte_len,1 FROM media WHERE id=1;
         INSERT INTO drafts(id,user_id,client_key) VALUES(2,2,'private');
         INSERT INTO draft_media VALUES(2,2,0);
         INSERT INTO media_work(media_id,status,lease_token) VALUES(1,'running','old');
         UPDATE users SET deletion_requested_at=CURRENT_TIMESTAMP,deletion_scheduled_at=CURRENT_TIMESTAMP WHERE id=1;",
    )?;
    drop(conn);
    let a = crate::db::connect(&paths.database_path).await?;
    let b = crate::db::connect(&paths.database_path).await?;
    let (left, right, _) = tokio::try_join!(
        finalize_due_deletions(&a, &paths),
        finalize_due_deletions(&b, &paths),
        recover_pending_media_deletions(&a, &paths)
    )?;
    assert_eq!(left + right, 1);
    let [original, stored, thumb] = variants(&paths);
    assert!(!original.exists() && !thumb.exists());
    assert_eq!(fs::read(stored)?, b"fixture image");
    let conn = Connection::open(&paths.database_path)?;
    assert_eq!(pending(&conn)?, 0);
    assert_eq!(conn.query_row(
        "SELECT m.id FROM media m JOIN draft_media d ON d.media_id=m.id
         JOIN media_work w ON w.media_id=m.id WHERE m.canonical_media_id IS NULL AND w.status='queued'",
        [], |row| row.get::<_,i64>(0))?, 2);
    Ok(())
}

#[test]
fn stale_legacy_records_cannot_authorize_replacement_files_or_another_database()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("instance"));
    let mut conn = fixture(&paths)?;
    let other = RuntimePaths::from_data_dir(dir.path().join("other"));
    let mut wrong_db = fixture(&other)?;
    let replacement = paths.uploads_videos.join("reused.webm");
    fs::write(&replacement, b"new upload")?;
    let journal = legacy_journal(&paths.tmp_dir, 12, std::slice::from_ref(&replacement))?;
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut wrong_db, &paths)?,
        0
    );
    assert!(journal.is_file() && replacement.is_file());
    fs::File::options()
        .write(true)
        .open(&journal)?
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100_000))?;
    assert_eq!(
        recover_pending_media_deletions_blocking(&mut conn, &paths)?,
        0
    );
    assert_eq!(fs::read(replacement)?, b"new upload");
    assert!(journal.is_file());
    Ok(())
}
