//! Register signals before any terminal input. Bound HTTP drain independently of workers.
use std::io;
use std::time::Duration;
use tokio::sync::watch;
use tracing::warn;

pub fn shutdown_sender() -> anyhow::Result<watch::Sender<bool>> {
    let (tx, _) = watch::channel(false);
    let sender = tx.clone();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut quit = signal(SignalKind::quit())?;
        tokio::spawn(async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {}, _ = hangup.recv() => {}, _ = quit.recv() => {} }
            sender.send_replace(true);
        });
    }
    #[cfg(windows)]
    {
        let mut interrupt = tokio::signal::windows::ctrl_c()?;
        let mut terminate = tokio::signal::windows::ctrl_break()?;
        tokio::spawn(async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            sender.send_replace(true);
        });
    }
    #[cfg(not(any(unix, windows)))]
    anyhow::bail!("unsupported terminal platform");
    Ok(tx)
}

pub(super) async fn serve_until_shutdown<F>(
    server: F,
    shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()>
where
    F: std::future::IntoFuture<Output = io::Result<()>>,
{
    let future = server.into_future();
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => result?,
        () = wait_for_shutdown(shutdown) => {
            if let Ok(result) = tokio::time::timeout(Duration::from_secs(30), &mut future).await {
                result?;
            } else {
                warn!(target: "rustpost::cli", "HTTP shutdown exceeded 30 seconds; cancelling active requests");
            }
        }
    }
    Ok(())
}

pub async fn wait_for_shutdown(mut shutdown_rx: watch::Receiver<bool>) {
    while !*shutdown_rx.borrow() {
        if shutdown_rx.changed().await.is_err() {
            break;
        }
    }
}
