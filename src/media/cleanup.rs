//! File cleanup runs on the database worker, under its snapshot lease and
//! an IMMEDIATE transaction. No writer can claim a path between lookup and unlink.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, ensure};
use rusqlite::{OptionalExtension as _, Transaction};

use crate::runtime::RuntimePaths;

pub(crate) struct ManagedFiles<'a> {
    paths: &'a RuntimePaths,
    roots: [(&'a Path, PathBuf); 4],
}

impl<'a> ManagedFiles<'a> {
    pub(crate) fn new(tx: &Transaction<'_>, paths: &'a RuntimePaths) -> anyhow::Result<Self> {
        let database = tx.path().context("no active media database")?;
        ensure!(
            Path::new(database).canonicalize()? == paths.database_path.canonicalize()?,
            "media database does not belong to this instance"
        );
        let canonical_root = paths.data_dir.canonicalize()?;
        // Permit an alias above the instance (e.g. /var on macOS), never
        // a redirected uploads tree or a symlinked managed directory.
        let uploads = paths.data_dir.join("uploads");
        ensure!(
            fs::symlink_metadata(&uploads)?.is_dir(),
            "unsafe uploads directory"
        );
        let canonical = canonical_root.join("uploads");
        let roots: [(&Path, PathBuf); 4] = [
            (&paths.uploads_originals, canonical.join("originals")),
            (&paths.uploads_images, canonical.join("images")),
            (&paths.uploads_videos, canonical.join("videos")),
            (&paths.uploads_thumbs, canonical.join("thumbs")),
        ];
        for (dir, expected) in &roots {
            ensure!(
                fs::symlink_metadata(dir)?.is_dir() && dir.canonicalize()? == *expected,
                "unsafe upload directory {}",
                dir.display()
            );
        }
        Ok(Self { paths, roots })
    }

    /// Accept only a single managed leaf. Do not follow a link and then
    /// unlink its target, or trim a malformed record into a different path.
    pub(crate) fn resolve(&self, raw: &str) -> anyhow::Result<PathBuf> {
        let path = Path::new(raw);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("no media filename")?;
        ensure!(
            path.is_absolute()
                && !super::has_parent_component(path)
                && raw.trim() == raw
                && !raw.chars().any(char::is_control)
                && !name.contains([':', '\\'])
                && !name.ends_with(['.', ' ']),
            "unsafe media path"
        );
        let parent = path.parent().context("missing media directory")?;
        for (root, canonical) in &self.roots {
            if (parent == *root || parent == canonical)
                && path.as_os_str() == parent.join(name).as_os_str()
            {
                return Ok(root.join(name));
            }
        }
        anyhow::bail!("media path outside managed upload directories")
    }

    /// Compare both physical and served names. Include every media row,
    /// including aliases and private drafts, regardless of visibility or owner.
    /// Bound memory by the pending batch even on a large instance.
    pub(crate) fn live_keys<'p>(
        &self,
        tx: &Transaction<'_>,
        candidates: impl Iterator<Item = &'p Path>,
    ) -> anyhow::Result<BTreeSet<String>> {
        let names = candidates
            .filter_map(Path::file_name)
            .filter_map(std::ffi::OsStr::to_str)
            .map(str::to_lowercase)
            .collect::<BTreeSet<_>>();
        let mut stmt = tx.prepare(
            "SELECT original_path, stored_path, thumbnail_path,
                    original_public_path, public_path, thumbnail_public_path FROM media",
        )?;
        let mut rows = stmt.query([])?;
        let mut keys = BTreeSet::new();
        while let Some(row) = rows.next()? {
            for column in 0..6 {
                let Some(value) = row.get::<_, Option<String>>(column)? else {
                    continue;
                };
                if value.is_empty() {
                    continue;
                }
                let key = if column < 3 {
                    self.key(&self.resolve(&value)?)?
                } else {
                    value.to_lowercase()
                };
                if key
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| names.contains(name))
                {
                    keys.insert(key);
                }
            }
        }
        Ok(keys)
    }

    pub(crate) fn key(&self, path: &Path) -> anyhow::Result<String> {
        Ok(super::public_upload_path(self.paths, path)?.to_lowercase())
    }
}

pub(crate) fn file_metadata(path: &Path) -> anyhow::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "not a regular media file");
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

const MAX_ATTEMPTS: i64 = 8;
const BATCH_SIZE: usize = 128;

/// A hint for immediate work, never proof of ownership. Replay always
/// reads the actual committed record again under the write lock.
#[derive(Default)]
pub(crate) struct Batch(Vec<String>);

impl Batch {
    /// Once the caller commits, a cleanup error must not turn the committed
    /// account or post deletion into an apparent failure.
    pub(crate) fn finish(self, conn: &mut rusqlite::Connection, paths: &RuntimePaths) -> usize {
        if self.0.is_empty() {
            return 0;
        }
        replay(conn, paths, Some(self), |path| fs::remove_file(path)).unwrap_or_else(|error| {
            tracing::warn!(%error, "committed media cleanup deferred to maintenance");
            0
        })
    }
}

/// Capture a replacement guard without reading potentially large media on
/// the database worker. Restores independently revoke all archived records.
pub(crate) fn fingerprint(metadata: &fs::Metadata) -> anyhow::Result<String> {
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let size = metadata.len();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(format!(
            "{}:{}:{size}:{modified}",
            metadata.dev(),
            metadata.ino()
        ))
    }
    #[cfg(not(unix))]
    {
        let created = metadata
            .created()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        Ok(format!("{created}:{size}:{modified}"))
    }
}

pub(crate) fn unlink_matching(
    path: &Path,
    expected: &str,
    unlink: impl FnOnce(&Path) -> std::io::Result<()>,
) -> anyhow::Result<bool> {
    let Some(metadata) = file_metadata(path)? else {
        return Ok(false);
    };
    ensure!(
        fingerprint(&metadata)? == expected,
        "media file has changed since deletion"
    );
    match unlink(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn enqueue(
    tx: &Transaction<'_>,
    paths: &RuntimePaths,
    candidates: BTreeSet<String>,
) -> anyhow::Result<Batch> {
    let mut batch = Batch::default();
    if candidates.is_empty() {
        return Ok(batch);
    }
    let files = ManagedFiles::new(tx, paths)?;
    let live = files.live_keys(tx, candidates.iter().map(Path::new))?;
    for raw in candidates {
        let path = files.resolve(&raw)?;
        if live.contains(&files.key(&path)?) {
            continue;
        }
        let Some(metadata) = file_metadata(&path)? else {
            continue;
        };
        let path = path.to_str().context("non-UTF-8 media path")?;
        tx.execute(
            "INSERT INTO pending_media_cleanup(path,fingerprint) VALUES(?1,?2)
             ON CONFLICT(path) DO UPDATE SET fingerprint=excluded.fingerprint,attempts=0,last_error=''",
            rusqlite::params![path, fingerprint(&metadata)?],
        )?;
        if batch.0.len() < BATCH_SIZE {
            batch.0.push(path.to_owned());
        }
    }
    Ok(batch)
}

pub(crate) fn recover(
    conn: &mut rusqlite::Connection,
    paths: &RuntimePaths,
) -> anyhow::Result<usize> {
    replay(conn, paths, None, |path| fs::remove_file(path))
}

fn replay(
    conn: &mut rusqlite::Connection,
    paths: &RuntimePaths,
    batch: Option<Batch>,
    unlink: impl Fn(&Path) -> std::io::Result<()>,
) -> anyhow::Result<usize> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let candidates = if let Some(batch) = batch {
        batch.0
    } else {
        let mut stmt = tx.prepare(
            "SELECT path FROM pending_media_cleanup WHERE attempts < ?1 ORDER BY attempts, rowid LIMIT ?2",
        )?;
        stmt.query_map(
            rusqlite::params![MAX_ATTEMPTS, i64::try_from(BATCH_SIZE)?],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<String>>>()?
    };
    if candidates.is_empty() {
        return Ok(0);
    }
    let files = ManagedFiles::new(&tx, paths)?;
    let live = files.live_keys(&tx, candidates.iter().map(Path::new))?;
    let mut removed = 0;
    for raw in candidates {
        let Some(expected) = tx
            .query_row(
                "SELECT fingerprint FROM pending_media_cleanup WHERE path=?1 AND attempts < ?2",
                rusqlite::params![raw, MAX_ATTEMPTS],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            continue;
        };
        let result = (|| -> anyhow::Result<bool> {
            let path = files.resolve(&raw)?;
            if live.contains(&files.key(&path)?) {
                // A new owner cancels the old intent permanently.
                return Ok(false);
            }
            unlink_matching(&path, &expected, &unlink)
        })();
        match result {
            Ok(deleted) => {
                tx.execute("DELETE FROM pending_media_cleanup WHERE path=?", [&raw])?;
                removed += usize::from(deleted);
            }
            Err(error) => {
                tx.execute(
                    "UPDATE pending_media_cleanup SET attempts=attempts+1,last_error=? WHERE path=?",
                    rusqlite::params![error.to_string(), raw],
                )?;
                tracing::warn!(path = %raw, %error, "retaining failed media cleanup for retry or review");
            }
        }
    }
    tx.commit()?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, ErrorCode};

    #[test]
    fn writer_is_excluded_through_unlink_and_failures_are_bounded() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
        paths.ensure()?;
        let mut conn = Connection::open(&paths.database_path)?;
        conn.execute_batch(include_str!("../db/schema/baseline.sql"))?;
        let other = Connection::open(&paths.database_path)?;
        other.busy_timeout(std::time::Duration::ZERO)?;
        let file = paths.uploads_images.join("failed.webp");
        let replaced = paths.uploads_images.join("replaced.webp");
        fs::write(&file, b"remove")?;
        fs::write(&replaced, b"first")?;
        let tx = conn.transaction()?;
        let candidates = [&file, &replaced]
            .into_iter()
            .map(|p| p.display().to_string())
            .collect();
        enqueue(&tx, &paths, candidates)?;
        tx.commit()?;
        fs::write(&replaced, b"replacement")?;
        let failures = std::cell::Cell::new(0);
        let fail = |path: &Path| {
            assert_eq!(path, file);
            let result = other.execute("INSERT INTO media(original_filename,stored_path,public_path,mime_type,media_kind,byte_len)
             VALUES('race.webp',?1,'/uploads/images/failed.webp','image/webp','image',6)",[path.to_str()]);
            assert_eq!(
                result.err().and_then(|e| e.sqlite_error_code()),
                Some(ErrorCode::DatabaseBusy)
            );
            failures.set(failures.get() + 1);
            Err(std::io::Error::other("injected unlink failure"))
        };
        for _ in 0..=MAX_ATTEMPTS {
            assert_eq!(replay(&mut conn, &paths, None, fail)?, 0);
        }
        assert_eq!(failures.get(), MAX_ATTEMPTS);
        let (attempts, error): (i64, String) = conn.query_row(
            "SELECT attempts,last_error FROM pending_media_cleanup WHERE path=?",
            [file.to_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(
            (attempts, error.as_str()),
            (MAX_ATTEMPTS, "injected unlink failure")
        );
        conn.execute("UPDATE pending_media_cleanup SET attempts=0", [])?;
        assert_eq!(recover(&mut conn, &paths)?, 1);
        assert!(!file.exists());
        assert_eq!(fs::read(replaced)?, b"replacement");
        Ok(())
    }
}
