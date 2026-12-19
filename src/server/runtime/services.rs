//! Own every background handle until admitted work has drained.
use crate::{
    backup, console, db,
    ffmpeg::FfmpegStatus,
    server::{self, status},
};
use tokio::{sync::watch, task::JoinHandle};

pub(super) struct Workers {
    background: JoinHandle<()>,
    backup: JoinHandle<()>,
    maintenance: JoinHandle<()>,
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
        let background = crate::background::spawn(
            pool.clone(),
            settings.clone(),
            paths.clone(),
            ffmpeg,
            stop.clone(),
        );
        status::phase(&context.live, status::Phase::Listening);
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
            background,
            backup,
            maintenance,
        })
    }

    pub(super) async fn drain(
        self,
        onion: Option<JoinHandle<()>>,
        operations: &console::operations::Operations,
    ) -> anyhow::Result<()> {
        let mut failed = false;
        // Admitted transactional work is owned and drained rather than detached.
        for (index, worker) in [self.backup, self.maintenance].into_iter().enumerate() {
            if worker.await.is_err() {
                operations.set(
                    index,
                    console::operations::TaskState::Failed,
                    "background worker terminated unexpectedly",
                );
                failed = true;
            }
        }
        if let Some(onion) = onion
            && onion.await.is_err()
        {
            failed = true;
        }
        let background = self.background.await.map_err(anyhow::Error::from);
        anyhow::ensure!(
            !failed,
            "a background worker terminated unexpectedly during service"
        );
        background
    }
}
