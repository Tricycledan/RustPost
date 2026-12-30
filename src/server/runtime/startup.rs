//! Database and first-admin setup precede capability probes and listener admission.

use std::net::SocketAddr;
use tokio::sync::watch;

use super::wait_for_shutdown;
use crate::terminal::{prompts::prompt_credentials, stderr_raw, stdout_raw};
use crate::{admin, config, console, db, server::status, terminal, tor};

pub(super) async fn initialize(
    paths: &config::RuntimePaths,
    settings: &config::Settings,
    shutdown: watch::Receiver<bool>,
) -> anyhow::Result<db::SqlitePool> {
    stderr_raw(format_args!(
        "[STARTING] opening database and validating schema\n"
    ));
    let pool = db::connect(&paths.database_path).await?;
    migrate_database(&pool).await?;
    ensure_first_admin_interactive(&pool, settings, paths, shutdown.clone()).await?;
    anyhow::ensure!(!*shutdown.borrow(), "startup cancelled");
    Ok(pool)
}

pub async fn migrate_database(pool: &db::Db) -> anyhow::Result<()> {
    if let Some(source) = db::migrate_from(pool).await? {
        stderr_raw(format_args!(
            "Migrated database from {source} to RustPost {}.\n",
            db::CURRENT_RELEASE
        ));
    }
    Ok(())
}

async fn ensure_first_admin_interactive(
    pool: &db::SqlitePool,
    settings: &config::Settings,
    paths: &config::RuntimePaths,
    shutdown: watch::Receiver<bool>,
) -> anyhow::Result<i64> {
    let count = admin::admin_count(pool).await?;
    if count > 0 || !settings.admin.create_admin_on_first_boot {
        return Ok(count);
    }
    if !terminal::input::available() {
        stderr_raw(format_args!(
            "{}",
            terminal::render_first_admin_non_interactive(paths)
        ));
        admin::ensure_first_boot_admin_hint(pool).await?;
        return Ok(count);
    }
    stderr_raw(format_args!(
        "{}",
        terminal::render_first_admin_setup(paths)
    ));
    let settings_for_prompt = settings.clone();
    let credentials = tokio::task::spawn_blocking(move || {
        prompt_credentials(&settings_for_prompt, shutdown, true, true)
    })
    .await??;
    admin::create_admin_with_display_name(
        pool,
        settings,
        &credentials.username,
        &credentials.password,
        credentials.display_name.as_deref(),
    )
    .await?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_command_success(
            "RustPost admin created",
            &[
                terminal::row("Username", credentials.username),
                terminal::row(
                    "Display name",
                    credentials
                        .display_name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "(same as username)".to_owned()),
                ),
                terminal::row("Next step", "starting RustPost"),
            ],
        )
    ))?;
    admin::admin_count(pool).await
}

pub(super) async fn initialize_tor(
    context: &console::Context,
    target: Option<SocketAddr>,
    shutdown: &watch::Receiver<bool>,
) -> anyhow::Result<()> {
    if context.settings.tor.tor_only {
        status::phase(
            &context.live,
            status::Phase::Starting("bootstrapping Tor; publication and reachability unverified"),
        );
        let started = tokio::select! {
            result = tor::start(&context.settings.tor, &context.paths, target) => result?,
            () = wait_for_shutdown(shutdown.clone()) => anyhow::bail!("startup cancelled"),
        };
        context.tor.replace_with(&started);
    }
    Ok(())
}

pub(super) async fn initialize_media(
    context: &console::Context,
    shutdown: &watch::Receiver<bool>,
) -> anyhow::Result<crate::ffmpeg::FfmpegStatus> {
    status::phase(
        &context.live,
        status::Phase::Starting("probing FFmpeg (up to 20s)"),
    );
    let ffmpeg = tokio::select! {
        value = crate::ffmpeg::probe(&context.settings.media) => value,
        () = wait_for_shutdown(shutdown.clone()) => anyhow::bail!("startup cancelled"),
    };
    if let Ok(mut visible) = context.ffmpeg.lock() {
        *visible = Some(ffmpeg.clone());
    }
    Ok(ffmpeg)
}
