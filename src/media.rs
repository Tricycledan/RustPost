use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use axum::extract::multipart::Field;
use rusqlite::{OptionalExtension as _, params};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use crate::config::Settings;
use crate::db::SqlitePool;
use crate::ffmpeg::FfmpegStatus;
use crate::rejection::Rejection;
use crate::runtime::RuntimePaths;

const PROFILE_PICTURE_THUMB_SIZE: u16 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Markdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileMediaSlot {
    Picture,
    Banner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaHashKind {
    Original,
    Normalized,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StoredMedia {
    pub(crate) id: i64,
    stored_path: String,
    public_path: String,
    mime_type: String,
    media_kind: String,
    original_sha256: String,
    normalized_sha256: Option<String>,
    is_nsfw: bool,
}

#[derive(Debug)]
struct StoredVariant {
    cleanup: StagedUploadGuard,
    path: PathBuf,
    public_path: String,
    mime_type: String,
    state: String,
    stderr: String,
}

struct UploadContext<'a> {
    pool: &'a SqlitePool,
    settings: &'a Settings,
    paths: &'a RuntimePaths,
    ffmpeg: &'a FfmpegStatus,
    background: bool,
}

struct StagedUpload {
    reservation: crate::storage_limits::Reservation,
    owner_user_id: Option<i64>,
    original_filename: String,
    staging: StagedUploadGuard,
    bytes: u64,
}

struct PreparedUpload {
    reservation: crate::storage_limits::Reservation,
    owner_user_id: Option<i64>,
    original_filename: String,
    staging: StagedUploadGuard,
    bytes: u64,
    mime: String,
    media_kind: MediaKind,
    original_sha256: String,
}

#[derive(Debug)]
struct StagedUploadGuard {
    path: PathBuf,
    armed: bool,
}

impl StagedUploadGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    const fn disarm(&mut self) {
        self.armed = false;
    }

    async fn remove(&mut self) {
        if remove_staged_upload(&self.path).await {
            self.disarm();
        }
    }
}

impl Drop for StagedUploadGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                diagnostic = crate::console::operations::failure_reason(&error.into()),
                "temp file cleanup failed"
            );
        }
    }
}

struct NewMediaRecord {
    reservation_id: String,
    cleanup: Vec<StagedUploadGuard>,
    owner_user_id: Option<i64>,
    original_filename: String,
    original_path: Option<String>,
    original_public_path: Option<String>,
    stored_path: String,
    public_path: String,
    mime_type: String,
    media_kind: String,
    byte_len: i64,
    conversion_state: String,
    ffmpeg_stderr: String,
    original_sha256: String,
    normalized_sha256: String,
}

impl ProfileMediaSlot {
    const fn column(self) -> &'static str {
        match self {
            Self::Picture => "profile_picture_media_id",
            Self::Banner => "banner_media_id",
        }
    }
}

impl MediaKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Markdown => "markdown",
        }
    }

    /// Family agreement is independent of this instance's upload lists.
    /// Format-1 archives can have mixed-case subtypes, checked against the
    /// actual bytes by the importer before normalization.
    pub(crate) fn from_mime(mime: &str) -> Option<Self> {
        if mime == markdown::MIME {
            return Some(Self::Markdown);
        }
        let (family, subtype) = mime.split_once('/')?;
        if subtype.is_empty()
            || !subtype
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-+._".contains(&b))
        {
            return None;
        }
        match family {
            "image" => Some(Self::Image),
            "video" => Some(Self::Video),
            _ => None,
        }
    }

    /// New binary uploads must be identifiable by the content probe.
    pub(crate) fn sniffable(mime: &str) -> Option<Self> {
        Self::from_mime(mime)
            .filter(|kind| *kind != Self::Markdown && infer::is_mime_supported(mime))
    }

    /// Use fixed extensions, including the historical fallbacks for custom lists.
    pub(crate) fn extension(self, mime: &str) -> &'static str {
        match self {
            Self::Image => match mime {
                "image/jpeg" => "jpg",
                "image/png" => "png",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "img",
            },
            Self::Video => match mime {
                "video/webm" => "webm",
                "video/quicktime" => "mov",
                // MP4 and historical custom video types both use .mp4.
                _ => "mp4",
            },
            Self::Markdown => "md",
        }
    }
}

/// Upper bound used to reject decompression-bomb style images before ffmpeg
/// decodes them. 100 megapixels is far above any realistic profile or post
/// image while keeping a full RGBA decode under ~400 MB.
const MAX_IMAGE_PIXELS: u64 = 100_000_000;

/// Number of leading bytes inspected for content-based media type detection.
///
/// The `infer` signatures are all at the start of a file, so a bounded prefix
/// is enough and avoids loading an entire upload (potentially hundreds of
/// megabytes of video) into memory.
const MEDIA_SNIFF_PREFIX_BYTES: usize = 64 * 1024;

pub(crate) mod markdown;
mod upload;
pub(crate) use upload::PostUpload;
pub use upload::{UploadField, save_upload};
use upload::{remove_staged_upload, save_upload_inner};
mod probe;
use probe::{image_dimensions, sniff_and_hash};
mod deduplicate;
pub(crate) use deduplicate::{
    AliasMetadata, REUSE_ATTEMPTS, canonical_by_hash, find_duplicate_media,
};
use deduplicate::{try_insert_duplicate, try_insert_duplicate_after_canonical_conflict};
mod storage;
pub use storage::reject_path_tricks;
pub(crate) use storage::{claim_media_path, public_upload_path};
use storage::{has_parent_component, hash_file, hex_lower, safe_stored_media_path};
mod profile;
pub(crate) use profile::{
    ProfileMediaChange, apply_profile_media_changes, cleanup_replaced_profile_media,
};
pub use profile::{
    clear_profile_media, save_banner_upload, save_profile_picture_upload, set_profile_media,
};
pub(crate) mod cleanup;
mod delete;
pub use delete::{delete_media, delete_post_media, validate_post_media_deletion};
pub(crate) use delete::{detach_final_post, remove_unreferenced};
mod convert;
pub use convert::set_media_nsfw;
use convert::{classify, convert_or_original, stderr_summary_for_db};

/// Own media rows created for an unfinished multipart form. Cancellation or
/// rejection schedules conservative cleanup; referenced rows are never deleted.
pub(crate) struct PendingUploads {
    pool: SqlitePool,
    paths: RuntimePaths,
    ids: Vec<i64>,
    runtime: Option<tokio::runtime::Handle>,
}

impl PendingUploads {
    pub(crate) fn new(pool: &SqlitePool, paths: &RuntimePaths) -> Self {
        Self {
            pool: pool.clone(),
            paths: paths.clone(),
            ids: Vec::new(),
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }
    pub(crate) fn track(&mut self, id: i64) {
        self.ids.push(id);
    }
    pub(crate) fn commit(&mut self) {
        self.ids.clear();
    }
}

impl Drop for PendingUploads {
    fn drop(&mut self) {
        if self.ids.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.ids);
        let pool = self.pool.clone();
        let paths = self.paths.clone();
        if let Some(runtime) = &self.runtime {
            runtime.spawn(async move {
                for id in ids {
                    for attempt in 0..3 {
                        match delete_media(&pool, &paths, id).await {
                            Ok(()) => break,
                            Err(error) => {
                                let locked = error.chain().any(|cause| matches!(cause.downcast_ref::<rusqlite::Error>(), Some(rusqlite::Error::SqliteFailure(code, _)) if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)));
                                if locked && attempt < 2 {
                                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                                    continue;
                                }
                                tracing::debug!(media_id = id, error = %error, "unfinished upload cleanup retained referenced or inaccessible media");
                                break;
                            }
                        }
                    }
                }
            });
        }
    }
}

/// A committed media row whose ownership has not reached its upload handler.
/// Keeping this in the DB response also cleans rows when its receiver vanishes.
struct PendingMedia {
    id: i64,
    cleanup: PendingUploads,
}

impl PendingMedia {
    fn accept(mut self) -> i64 {
        self.cleanup.commit();
        self.id
    }
}

pub mod jobs;

// Pause one selected operation without interfering with concurrent tests or
// holding a SQLite transaction. A retry must not wait a second time.
#[cfg(test)]
pub(crate) mod handoff {
    use std::cell::Cell;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    tokio::task_local! {
        static PAUSE: Cell<Option<Arc<Barrier>>>;
    }

    pub async fn pause() {
        if let Ok(Some(barrier)) = PAUSE.try_with(Cell::take) {
            barrier.wait().await;
            barrier.wait().await;
        }
    }

    pub fn during<T: Send>(
        operation: impl Future<Output = anyhow::Result<T>> + Send,
        change: impl Future<Output = anyhow::Result<()>> + Send,
    ) -> impl Future<Output = anyhow::Result<T>> + Send {
        // A simultaneous upload and conversion can exceed the test thread's
        // future size budget. Keep the joined future off its stack.
        Box::pin(async move {
            let barrier = Arc::new(Barrier::new(2));
            let paused = PAUSE.scope(Cell::new(Some(Arc::clone(&barrier))), operation);
            let intervene = async {
                barrier.wait().await;
                change.await?;
                barrier.wait().await;
                anyhow::Ok(())
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                tokio::try_join!(paused, intervene)
            })
            .await??;
            Ok(result)
        })
    }
}
