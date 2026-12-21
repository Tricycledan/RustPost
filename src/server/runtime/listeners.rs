//! Keep the Arti backend on an ephemeral loopback socket in both network modes.
use super::shutdown::{serve_until_shutdown, wait_for_shutdown};
use crate::{config, console, server::status, tor};
use anyhow::Context as _;
use std::net::SocketAddr;
use tokio::sync::watch;
use tracing::{info, warn};

pub(super) async fn bind_onion_listener(
    settings: &config::TorSettings,
) -> anyhow::Result<Option<tokio::net::TcpListener>> {
    if !settings.enabled {
        return Ok(None);
    }
    Ok(Some(tokio::net::TcpListener::bind("127.0.0.1:0").await?))
}

pub(super) fn onion_listener_target(
    listener: Option<&tokio::net::TcpListener>,
) -> Option<SocketAddr> {
    let listener = listener?;
    listener.local_addr().ok()
}

pub(super) async fn bind_primary(
    context: &console::Context,
    onion_listener: &mut Option<tokio::net::TcpListener>,
) -> anyhow::Result<tokio::net::TcpListener> {
    let settings = &context.settings;
    let live = &context.live;
    let listener = if settings.tor.tor_only {
        onion_listener
            .take()
            .context("Tor-only requires loopback listener")?
    } else {
        let addr = settings.server.listener_address()?;
        tokio::net::TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind RustPost server at {addr}"))?
    };
    if !settings.tor.tor_only
        && let Ok(mut state) = live.lock()
    {
        state.clearnet = Some(listener.local_addr()?);
    }
    Ok(listener)
}

struct OnionEndpoint(status::Live);
impl Drop for OnionEndpoint {
    fn drop(&mut self) {
        if let Ok(mut live) = self.0.lock() {
            live.onion_target = None;
        }
    }
}

pub(super) async fn observe_onion(
    listener: Option<tokio::task::JoinHandle<()>>,
    status: &tor::TorStatus,
) -> anyhow::Result<()> {
    if let Some(task) = listener
        && task.await.is_err()
    {
        status.fail("onion listener task failed");
        warn!(target: "rustpost::cli", "Tor onion forwarding listener failed");
        anyhow::bail!("onion listener task failed");
    }
    Ok(())
}

pub(super) fn spawn_onion_forwarding(
    listener: Option<tokio::net::TcpListener>,
    app: axum::Router,
    context: &console::Context,
    onion_target: Option<SocketAddr>,
    shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let paths = context.paths.clone();
    let settings = context.settings.tor.clone();
    let tor_status = context.tor.clone();
    let live = context.live.clone();
    let app = app.layer(axum::Extension(crate::csrf::OnionTransport));
    tokio::spawn(async move {
        let _endpoint = OnionEndpoint(live);
        let Some(listener) = listener else {
            tor_status.fail("onion listener unavailable");
            return;
        };
        let startup = tokio::select! {
            result = tor::start(&settings, &paths, onion_target) => result,
            () = wait_for_shutdown(shutdown_rx.clone()) => return,
        };
        let started = match startup {
            Ok(status) => status,
            Err(error) => {
                tor_status.fail("Tor startup task failed");
                warn!(target: "rustpost::cli", error = %error, "Tor onion service startup task failed");
                return;
            }
        };
        tor_status.replace_with(&started);
        // Shutdown can race publication of this optional runtime.
        if *shutdown_rx.borrow() {
            tor_status.request_stop();
            return;
        }
        if !started.running() {
            return;
        }
        let addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => {
                tor_status.fail("onion listener address unavailable");
                warn!(target: "rustpost::cli", error = %error, "Tor onion listener address unavailable");
                return;
            }
        };
        info!(target: "rustpost::cli", %addr, "RustPost listening on loopback for Arti onion forwarding");
        if let Err(error) = serve_until_shutdown(
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(wait_for_shutdown(shutdown_rx.clone())),
            shutdown_rx,
        )
        .await
        {
            tor_status.fail("onion forwarding listener failed");
            warn!(target: "rustpost::cli", error = %error, "Tor onion forwarding listener failed");
        }
    })
}

#[tokio::test]
async fn optional_listener_loss_is_visible_before_and_after_shutdown() -> anyhow::Result<()> {
    let status = tor::TorStatus::starting();
    let listener = tokio::spawn(std::future::pending::<()>());
    listener.abort();
    assert!(observe_onion(Some(listener), &status).await.is_err());
    assert_eq!(
        status.operational_summary(),
        "[FAILED] onion listener task failed"
    );
    status.stop().await?;
    assert_eq!(
        status.error().as_deref(),
        Some("onion listener task failed")
    );
    Ok(())
}
