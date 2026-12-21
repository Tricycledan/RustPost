//! Shared attachment updates and cleanup for post and draft submissions.

use rusqlite::params;

use crate::db::SqlitePool;
use crate::errors::{AppError, AppResult};
use crate::media;
use crate::rejection::Rejection;
use crate::server::AppState;

pub(in crate::server) async fn set_new_descriptions(
    pool: &SqlitePool,
    owner: Option<i64>,
    descriptions: Vec<(i64, String)>,
) -> AppResult<()> {
    pool.call(move |conn| {
        let tx=conn.transaction()?;
        for (id,text) in descriptions {
            anyhow::ensure!(text.chars().count()<=1000,Rejection::Invalid("image descriptions are limited to 1000 characters"));
            let changed=tx.execute("UPDATE media SET alt_text=? WHERE id=? AND owner_user_id IS ? AND NOT EXISTS(SELECT 1 FROM post_media WHERE media_id=?) AND NOT EXISTS(SELECT 1 FROM draft_media WHERE media_id=?)",params![text,id,owner,id,id])?;
            anyhow::ensure!(changed==1,Rejection::Invalid("new attachment not found; select it again"));
        }
        tx.commit()?;Ok(())
    }).await.map_err(AppError::composer)
}

pub(in crate::server) async fn cleanup_unattached(state: &AppState, ids: &[i64]) {
    for id in ids {
        let media_id = *id;
        let attached = state.pool.call(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM post_media WHERE media_id=?1
                 UNION ALL SELECT 1 FROM draft_media WHERE media_id=?1
                 UNION ALL SELECT 1 FROM users WHERE profile_picture_media_id=?1 OR banner_media_id=?1)",
                [media_id],
                |row| row.get::<_, bool>(0),
            )?)
        }).await;
        match attached {
            Ok(false) => cleanup_post_uploads(state, &[media_id]).await,
            Ok(true) => {}
            Err(error) => tracing::warn!(
                diagnostic = crate::console::operations::failure_reason(&error),
                "media cleanup could not verify references"
            ),
        }
    }
}

/// Deletes media rows and files that were uploaded for a post that was never
/// created, so rejected or failed submissions do not leave orphaned uploads.
pub(in crate::server) async fn cleanup_post_uploads(state: &AppState, media_ids: &[i64]) {
    for media_id in media_ids {
        if let Err(error) = media::delete_media(&state.pool, &state.paths, *media_id).await {
            tracing::warn!(
                target: "rustpost::server::posting",
                media_id,
                error = %error,
                "failed to clean up media uploaded for a rejected post"
            );
        }
    }
}
