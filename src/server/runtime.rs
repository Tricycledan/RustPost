//! Supervise one `RustPost` instance. The server router owns HTTP policy.
//! Tor-only startup must finish before serving. Optional Tor runs alongside HTTP.

mod listeners;
mod services;
mod shutdown;
mod startup;

use crate::{
    config, console, db, logging,
    server::{self, status},
    tor,
};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub use shutdown::{shutdown_sender, wait_for_shutdown};
pub use startup::migrate_database;

pub struct ServerOptions {
    pub console: console::Mode,
    pub ascii: bool,
    pub shutdown: watch::Sender<bool>,
    pub logs: logging::Logs,
}

pub async fn run_server(
    paths: config::RuntimePaths,
    settings: config::Settings,
    options: ServerOptions,
) -> anyhow::Result<()> {
    let _server_lease = crate::runtime::acquire_server_lease(&paths)?;
    crate::runtime::layout::require_current(&paths)?;
    let config::Config { paths, settings } = if paths.settings_path.try_exists()? {
        config::Config::read(paths)?
    } else {
        config::Config { paths, settings }
    };
    options.logs.persist(&paths.logs_dir)?;
    let pool = startup::initialize(&paths, &settings, options.shutdown.subscribe()).await?;
    let live = status::Live::default();
    let refresh = Arc::new(tokio::sync::Notify::new());
    let operations = console::operations::Operations::default();
    let (metrics, collectors) = if matches!(options.console, console::Mode::Off) {
        (console::metrics::Shared::default(), Vec::new())
    } else {
        console::metrics::spawn(&paths, options.shutdown.subscribe(), refresh.clone())
    };
    let ffmpeg_status = Arc::new(Mutex::new(None));
    let tor_status = if settings.tor.enabled {
        tor::TorStatus::starting()
    } else {
        tor::validate_startup(&settings.tor)
    };
    let context = console::Context {
        paths,
        settings,
        ffmpeg: ffmpeg_status,
        tor: tor_status,
        live: live.clone(),
        operations,
        metrics,
        logs: options.logs.clone(),
        started: std::time::Instant::now(),
        refresh,
        requests: Arc::default(),
        ascii: options.ascii,
    };
    let display =
        console::Console::start(context.clone(), options.console, options.shutdown.clone());
    let service = serve_runtime(&context, &pool, &options.shutdown).await;
    // Also reap a Tor-only forwarder if a later startup step failed.
    let result = service.and(context.tor.stop().await);
    if result.is_err() {
        status::phase(
            &live,
            status::Phase::Failed("server/startup failed; see command error"),
        );
    }
    options.shutdown.send_replace(true);
    for collector in collectors {
        if collector.await.is_err() {
            tracing::warn!("console metrics worker failed");
        }
    }
    if result.is_ok() {
        status::phase(&live, status::Phase::Stopped);
    }
    display.finish().await;
    result
}

async fn serve_runtime(
    context: &console::Context,
    pool: &db::SqlitePool,
    shutdown: &watch::Sender<bool>,
) -> anyhow::Result<()> {
    let paths = &context.paths;
    let settings = &context.settings;
    let live = &context.live;
    let tor_status = &context.tor;
    let stop = shutdown.subscribe();
    let ffmpeg = startup::initialize_media(context, &stop).await?;
    let mut onion_listener = listeners::bind_onion_listener(&settings.tor).await?;
    let onion_target = listeners::onion_listener_target(onion_listener.as_ref());
    if let Ok(mut state) = live.lock() {
        state.onion_target = onion_target;
    }
    startup::initialize_tor(context, onion_target, &stop).await?;
    let state = server::AppState::new(
        pool.clone(),
        settings.clone(),
        paths.clone(),
        ffmpeg.clone(),
        tor_status.clone(),
    );
    let app = server::router(state).layer(axum::middleware::from_fn_with_state(
        context.requests.clone(),
        console::requests::observe,
    ));
    let listener = listeners::bind_primary(context, &mut onion_listener).await?;
    let workers = services::Workers::start(context, pool, ffmpeg, &stop).await?;
    status::phase(live, status::Phase::Listening);
    let onion = if settings.tor.enabled && !settings.tor.tor_only {
        Some(listeners::spawn_onion_forwarding(
            onion_listener,
            app.clone(),
            context,
            onion_target,
            stop.clone(),
        ))
    } else {
        None
    };
    let app = if settings.tor.tor_only {
        app.layer(axum::Extension(crate::csrf::OnionTransport))
    } else {
        app
    };
    let service = shutdown::serve_until_shutdown(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(wait_for_shutdown(stop.clone())),
        stop.clone(),
    );
    let http = async {
        let result = service.await;
        if settings.tor.tor_only && result.is_err() {
            tor_status.fail("onion forwarding listener failed");
        }
        shutdown.send_replace(true);
        result
    };
    let stopping = async {
        wait_for_shutdown(stop).await;
        tor_status.request_stop();
        status::phase(live, status::Phase::Stopping);
    };
    // A worker exit and a listener exit both wake the same graceful stop path.
    // Never short-circuit a join while another task still owns admitted work.
    let (served, drained, (), onion_result) = tokio::join!(
        http,
        workers.supervise(context, shutdown),
        stopping,
        listeners::observe_onion(onion, tor_status)
    );
    drained.and(served).and(onion_result)
}
