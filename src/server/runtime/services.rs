//! Own every background handle until admitted work has drained.
use crate::{
    backup, console, db,
    ffmpeg::FfmpegStatus,
    server::{self, status},
};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use tokio::{sync::watch, task::JoinHandle};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Worker {
    Backup,
    Maintenance,
    Publication,
    Media,
}

impl Worker {
    const fn name(self) -> &'static str {
        match self {
            Self::Backup => "automatic backup scheduler",
            Self::Maintenance => "account maintenance worker",
            Self::Publication => "scheduled publishing worker",
            Self::Media => "media conversion worker",
        }
    }
}

pub(super) struct Workers {
    backup: JoinHandle<()>,
    maintenance: JoinHandle<()>,
    publication: JoinHandle<()>,
    media: JoinHandle<()>,
}

impl Workers {
    pub(super) async fn start(
        context: &console::Context,
        pool: &db::SqlitePool,
        ffmpeg: FfmpegStatus,
        stop: &watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let paths = &context.paths;
        let settings = &context.settings;
        let operations = &context.operations;
        crate::media::jobs::recover(pool).await?;
        #[cfg(test)]
        if let Some(workers) = tests::injected(context) {
            return Ok(workers);
        }
        let publication = tokio::spawn(crate::background::scheduled_loop(
            pool.clone(),
            settings.clone(),
            paths.clone(),
            stop.clone(),
        ));
        let media = tokio::spawn(crate::background::media_loop(
            pool.clone(),
            settings.clone(),
            paths.clone(),
            ffmpeg,
            stop.clone(),
        ));
        let backup = backup::spawn_automatic_scheduler_observed(
            paths.clone(),
            paths.settings_path.clone(),
            stop.clone(),
            operations.clone(),
        );
        let maintenance = server::spawn_maintenance_scheduler_observed(
            pool.clone(),
            paths.clone(),
            stop.clone(),
            operations.clone(),
        );

        Ok(Self {
            backup,
            maintenance,
            publication,
            media,
        })
    }

    /// Keep polling every handle, including throughout the HTTP drain. Joining
    /// in completion order lets a dead worker signal shutdown immediately.
    pub(super) async fn supervise(
        self,
        context: &console::Context,
        shutdown: &watch::Sender<bool>,
    ) -> anyhow::Result<()> {
        let mut pending = FuturesUnordered::from_iter(
            [
                (Worker::Backup, self.backup),
                (Worker::Maintenance, self.maintenance),
                (Worker::Publication, self.publication),
                (Worker::Media, self.media),
            ]
            .map(|(role, handle)| async move { (role, handle.await) }),
        );

        let mut failure = None;
        while let Some((role, result)) = pending.next().await {
            let reason = match result {
                Ok(()) if *shutdown.borrow() => continue,
                Ok(()) => "returned before shutdown",
                Err(error) if error.is_cancelled() => "was cancelled",
                Err(_) => "panicked",
            };
            let name = role.name();
            tracing::error!(diagnostic = name, "required service worker exited");
            let operation = match role {
                Worker::Backup => Some(0),
                Worker::Maintenance => Some(1),
                Worker::Publication | Worker::Media => None,
            };
            if let Some(index) = operation {
                context
                    .operations
                    .set(index, console::operations::TaskState::Failed, reason);
            }
            if failure.is_none() {
                failure = Some(anyhow::anyhow!("{name} {reason}"));
                status::phase(&context.live, status::Phase::Failed(name));
                shutdown.send_replace(true);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
