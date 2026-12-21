//! Synthetic admission and completion gates. No Arti client or sockets.

use super::*;
use crate::tor::TorStatus;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(10);

struct Request {
    admitted: oneshot::Sender<bool>,
    outcome: oneshot::Receiver<Transfer>,
}

async fn submit(
    source: &mpsc::Sender<Request>,
    expected: bool,
) -> anyhow::Result<oneshot::Sender<Transfer>> {
    let (admitted, decision) = oneshot::channel();
    let (complete, outcome) = oneshot::channel();
    source
        .send(Request { admitted, outcome })
        .await
        .map_err(|_| anyhow::anyhow!("admission closed"))?;
    assert_eq!(timeout(LIMIT, decision).await??, expected);
    Ok(complete)
}

struct Fixture {
    status: TorStatus,
    permits: Arc<Semaphore>,
    owner: Forwarder,
}

impl Fixture {
    fn start(limit: usize, drain: Duration) -> anyhow::Result<(Self, mpsc::Sender<Request>)> {
        let status = TorStatus::starting();
        status
            .inner
            .write()
            .map_err(|_| anyhow::anyhow!("test lock"))?
            .running = true;
        let permits = Arc::new(Semaphore::new(limit));
        let (send, mut receive) = mpsc::channel::<Request>(4);
        let owner = Forwarder::spawn(
            futures_util::stream::poll_fn(move |cx| receive.poll_recv(cx)),
            Arc::clone(&status.inner),
            Arc::clone(&permits),
            drain,
            |request| async move {
                let _ = request.admitted.send(true);
                request.outcome.await?
            },
            |request| async move {
                let _ = request.admitted.send(false);
            },
        );
        Ok((
            Self {
                status,
                permits,
                owner,
            },
            send,
        ))
    }

    async fn wait_until(&self, condition: fn(&TorStatus) -> bool) -> anyhow::Result<()> {
        timeout(LIMIT, async {
            while !condition(&self.status) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }

    async fn finish(&self, available: usize) -> anyhow::Result<()> {
        timeout(LIMIT, self.owner.finish()).await??;
        assert_eq!(self.permits.available_permits(), available);
        assert!(!self.status.running());
        Ok(())
    }
}

#[tokio::test]
async fn closed_source_keeps_its_failure_after_late_success_and_error() -> anyhow::Result<()> {
    let (f, source) = Fixture::start(2, LIMIT)?;
    let success = submit(&source, true).await?;
    let failure = submit(&source, true).await?;
    drop(source);
    f.wait_until(|status| !status.running()).await?;
    assert_eq!(
        f.status.error().as_deref(),
        Some("onion stream handler closed")
    );
    assert_eq!(f.permits.available_permits(), 0);
    assert!(success.send(Ok(true)).is_ok());
    assert!(
        failure
            .send(Err(anyhow::anyhow!("individual failure")))
            .is_ok()
    );
    f.finish(2).await?;
    assert!(f.status.snapshot().last_traffic.is_some());
    assert_eq!(f.status.state(), "failed");
    assert_eq!(
        f.status.operational_summary(),
        "[FAILED] onion stream handler closed"
    );
    Ok(())
}

#[tokio::test]
async fn shutdown_closes_admission_and_drains_transfers_without_reopening_status()
-> anyhow::Result<()> {
    let (f, source) = Fixture::start(1, LIMIT)?;
    let transfer = submit(&source, true).await?;
    assert!(submit(&source, false).await?.is_closed());
    f.owner.request_stop();
    timeout(LIMIT, source.closed()).await?;
    assert!(source.is_closed());
    assert_eq!(f.permits.available_permits(), 0);
    assert_eq!(f.status.state(), "stopped");
    assert!(transfer.send(Ok(true)).is_ok());
    f.finish(1).await?;
    assert!(f.status.snapshot().last_traffic.is_some());
    assert!(f.status.operational_summary().starts_with("[STOPPED]"));
    assert!(f.status.error().is_none());
    Ok(())
}

#[tokio::test]
async fn idle_and_stalled_forwarders_release_every_permit() -> anyhow::Result<()> {
    let (idle, source) = Fixture::start(1, LIMIT)?;
    idle.finish(1).await?;
    assert!(source.is_closed());
    let (busy, source) = Fixture::start(2, Duration::ZERO)?;
    let first = submit(&source, true).await?;
    let second = submit(&source, true).await?;
    busy.finish(2).await?;
    assert!(source.is_closed());
    assert!(first.is_closed() && second.is_closed());
    assert_eq!(busy.status.state(), "stopped");
    Ok(())
}

#[tokio::test]
async fn active_streams_can_recover_but_cannot_erase_listener_failure() -> anyhow::Result<()> {
    let (f, source) = Fixture::start(1, LIMIT)?;
    assert!(
        submit(&source, true)
            .await?
            .send(Err(anyhow::anyhow!("temporary")))
            .is_ok()
    );
    f.wait_until(|status| status.error().is_some()).await?;
    assert!(f.status.operational_summary().starts_with("[DEGRADED]"));
    assert!(submit(&source, true).await?.send(Ok(true)).is_ok());
    f.wait_until(|status| status.error().is_none()).await?;
    assert!(f.status.running());
    let late = submit(&source, true).await?;
    f.status.fail("onion forwarding listener failed");
    f.owner.request_stop();
    timeout(LIMIT, source.closed()).await?;
    assert!(late.send(Ok(true)).is_ok());
    f.finish(1).await?;
    f.status.stop().await?;
    assert_eq!(
        f.status.operational_summary(),
        "[FAILED] onion forwarding listener failed"
    );
    Ok(())
}
