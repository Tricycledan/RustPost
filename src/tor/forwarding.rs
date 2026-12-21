//! Own admitted transfers until completion or the end of a bounded drain.

use super::TorStatusSnapshot;
use futures_util::{Stream, StreamExt as _};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore, watch};
use tokio::task::{JoinError, JoinHandle, JoinSet};

#[cfg(test)]
mod tests;

type Status = Arc<RwLock<TorStatusSnapshot>>;
type Transfer = anyhow::Result<bool>;

pub(super) struct Forwarder {
    stop: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Forwarder {
    pub(super) fn spawn<S, F, R>(
        mut requests: S,
        status: Status,
        permits: Arc<Semaphore>,
        drain: Duration,
        forward: impl Fn(S::Item) -> F + Send + 'static,
        reject: impl Fn(S::Item) -> R + Send + 'static,
    ) -> Self
    where
        S: Stream + Unpin + Send + 'static,
        S::Item: Send,
        F: Future<Output = Transfer> + Send + 'static,
        R: Future<Output = ()> + Send,
    {
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut children = JoinSet::new();
            let reason = loop {
                // A continuously ready source must not starve shutdown or reaping.
                let request = tokio::select! {
                    biased;
                    _ = stopped.changed() => break None,
                    Some(result) = children.join_next(), if !children.is_empty() => {
                        record(&status, result);
                        continue;
                    }
                    item = requests.next() => match item {
                        Some(item) => item,
                        None => break Some("onion stream handler closed"),
                    }
                };
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    tokio::select! {
                        biased;
                        _ = stopped.changed() => break None,
                        () = reject(request) => {}
                    }
                    continue;
                };
                let transfer = forward(request);
                children.spawn(async move {
                    let _permit = permit;
                    transfer.await
                });
            };
            if let Ok(mut snapshot) = status.write() {
                snapshot.terminate(reason);
            }
            drop(requests);
            // One deadline covers the entire set, regardless of stream count.
            let finish = async {
                while let Some(result) = children.join_next().await {
                    record(&status, result);
                }
            };
            if tokio::time::timeout(drain, finish).await.is_err() {
                children.shutdown().await;
            }
        });
        Self {
            stop,
            task: Mutex::new(Some(task)),
        }
    }

    pub(super) fn request_stop(&self) {
        self.stop.send_replace(true);
    }

    pub(super) async fn finish(&self) -> Result<(), JoinError> {
        self.request_stop();
        // Keep ownership if this waiter is cancelled. Only one waiter joins.
        let mut task = self.task.lock().await;
        if let Some(handle) = task.as_mut() {
            let result = handle.await;
            *task = None;
            drop(task);
            result
        } else {
            Ok(())
        }
    }
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        // Last-resort cancellation also drops the parent's owned JoinSet.
        if let Some(task) = self.task.get_mut() {
            task.abort();
        }
    }
}

fn record(status: &Status, result: Result<Transfer, JoinError>) {
    let result = result.unwrap_or_else(|_| Err(anyhow::anyhow!("onion forwarding task failed")));
    match result {
        Ok(true) => {
            if let Ok(mut snapshot) = status.write() {
                snapshot.traffic_observed();
            }
        }
        Ok(false) => {}
        Err(error) => {
            if let Ok(mut snapshot) = status.write()
                && snapshot.running
            {
                snapshot.error = Some(format!("{error:#}"));
            }
            tracing::warn!(error = %error, "Tor onion stream forwarding failed");
        }
    }
}
