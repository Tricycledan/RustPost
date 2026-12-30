use std::io;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use tokio::sync::watch;
use tracing::info;

use crate::server::{ServerOptions, migrate_database, shutdown_sender, wait_for_shutdown};
use crate::terminal::{
    prompts::{prompt_credentials, prompt_password},
    stderr_raw, stdout_line, stdout_raw,
};
use crate::{
    admin, backup, config, console, db, demo_seed, logging, runtime, server, terminal, tor,
};
use zeroize::Zeroizing;

#[derive(Debug, Parser)]
#[command(
    name = "rustpost-cli",
    version,
    about = "Single-binary self-hosted microblog",
    after_help = "Common first run:\n  rustpost-cli init\n  rustpost-cli create-admin-interactive\n  rustpost-cli serve"
)]
struct Cli {
    /// Path to settings.toml. Defaults to <data-dir>/settings.toml.
    #[arg(long, help = "Path to settings.toml")]
    config: Option<PathBuf>,

    /// Runtime data directory. Defaults to rustpost-data beside the binary.
    #[arg(long, help = "Runtime data directory")]
    data_dir: Option<PathBuf>,

    /// Operational console: auto, tui, plain, or off. Redirected/dumb terminals use plain.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    console: console::Mode,

    /// Render Unicode data as explicit ASCII code points in the console.
    #[arg(long, global = true)]
    ascii: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the data directory and default settings file.
    #[command(about = "Create the data directory and default settings file")]
    Init,

    /// Validate settings and report optional service readiness.
    #[command(about = "Validate settings and optional service readiness")]
    Check,

    /// Create an administrator account with arguments from the command line.
    #[command(about = "Create an administrator account")]
    CreateAdmin {
        #[arg(help = "Administrator username")]
        username: String,
        #[arg(
            help = "Administrator password (prefer --password-stdin)",
            required_unless_present = "password_stdin"
        )]
        password: Option<String>,
        /// Read one password line from redirected stdin instead of argv.
        #[arg(long, conflicts_with = "password")]
        password_stdin: bool,
    },

    /// Create an administrator account with hidden password prompts.
    #[command(about = "Create an administrator account with hidden password prompts")]
    CreateAdminInteractive,

    /// Reset an administrator password.
    #[command(about = "Reset an administrator password")]
    ResetAdminPassword {
        #[arg(help = "Administrator username")]
        username: String,
        #[arg(
            help = "New password (prefer --password-stdin)",
            required_unless_present = "password_stdin"
        )]
        password: Option<String>,
        /// Read one password line from redirected stdin instead of argv.
        #[arg(long, conflicts_with = "password")]
        password_stdin: bool,
    },

    /// Reset a password with protected, cancellable prompts.
    ResetAdminPasswordInteractive { username: String },

    /// Seed demo data into an explicit target/debug data directory.
    #[command(about = "Seed demo data into an explicit data directory")]
    SeedDemo,

    /// Write a tar backup under the runtime backup directory.
    #[command(about = "Write a tar backup under the backup directory")]
    Backup {
        #[arg(long, help = "Include Tor onion service keys in the backup")]
        include_tor_keys: bool,
    },

    /// Fully verify a backup and rehearse migrations in temporary storage; live data is untouched.
    VerifyBackup {
        archive: PathBuf,
        #[arg(long)]
        include_tor_keys: bool,
    },

    /// Restore a backup tar archive into the runtime data directory.
    #[command(about = "Restore a backup tar archive into the data directory")]
    Restore {
        #[arg(help = "Backup archive to restore")]
        archive: PathBuf,
        #[arg(long, help = "Allow restoring Tor onion service keys")]
        include_tor_keys: bool,
    },

    /// Start the `RustPost` web server.
    #[command(about = "Start the RustPost web server")]
    Serve,
}

/// # Errors
/// Returns an error if startup or the selected command fails.
pub async fn run() -> anyhow::Result<()> {
    let logs = logging::init();
    let cli = Cli::parse();
    // Register OS handlers synchronously, before any prompt or raw mode.
    let shutdown = shutdown_sender()?;
    let command = cli.command.unwrap_or(Command::Serve);
    let (config, _snapshot_lease) = command_config(&command, cli.data_dir.as_deref(), cli.config)?;
    info!(data_dir = %config.paths.data_dir.display(), settings = %config.paths.settings_path.display(), "runtime paths ready");

    let result = run_command(
        command,
        config,
        cli.data_dir.is_some(),
        ServerOptions {
            console: cli.console,
            ascii: cli.ascii,
            shutdown,
            logs: logs.clone(),
        },
    )
    .await;
    if let Err(error) = &result
        && !error.chain().any(|source| {
            source
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
        })
    {
        tracing::error!(
            diagnostic = console::operations::failure_reason(error),
            "RustPost command failed"
        );
    }
    logs.finish().await;
    result
}

fn command_config(
    command: &Command,
    data_dir: Option<&std::path::Path>,
    config_path: Option<PathBuf>,
) -> anyhow::Result<(config::Config, Option<runtime::FileLease>)> {
    if matches!(
        command,
        Command::Restore { .. } | Command::VerifyBackup { .. }
    ) {
        // The archive plan resolves settings under ownership. Never initialize
        // or relocate a destination as a side effect of validating an archive.
        let mut paths = runtime::RuntimePaths::discover(data_dir)?;
        if let Some(path) = config_path {
            paths.settings_path = path;
        }
        return Ok((config::Config::read_or_default(paths)?, None));
    }
    let config = config::Config::load(data_dir, config_path, matches!(command, Command::Check))?;
    if matches!(
        command,
        Command::CreateAdmin { .. }
            | Command::CreateAdminInteractive
            | Command::ResetAdminPassword { .. }
            | Command::ResetAdminPasswordInteractive { .. }
            | Command::SeedDemo
    ) {
        let lease = runtime::snapshot_lease(&config.paths, false)
            .context("a backup snapshot is in progress")?;
        runtime::layout::require_current(&config.paths)?;
        return Ok((config::Config::read(config.paths)?, Some(lease)));
    }
    Ok((config, None))
}

async fn run_command(
    command: Command,
    config: config::Config,
    has_explicit_data_dir: bool,
    options: ServerOptions,
) -> anyhow::Result<()> {
    let config::Config { paths, settings } = config;
    let database = AdminDatabase {
        paths: &paths,
        settings: &settings,
    };
    match command {
        Command::Init => {
            stdout_raw(format_args!(
                "{}",
                terminal::render_init(&paths, &paths.settings_path)
            ))?;
            Ok(())
        }
        Command::Check => check_command(&paths, &settings).await,
        Command::CreateAdmin {
            username,
            password,
            password_stdin,
        } => {
            let password =
                command_password(password, password_stdin, options.shutdown.subscribe()).await?;
            let pool = open_database(&paths).await?;
            create_admin_command(&pool, &database, username, password).await
        }
        Command::CreateAdminInteractive => {
            terminal::input::ensure_available()?;
            let pool = open_database(&paths).await?;
            let first_admin = admin::admin_count(&pool).await? == 0;
            let settings = settings.clone();
            let stop = options.shutdown.subscribe();
            let credentials = tokio::task::spawn_blocking(move || {
                prompt_credentials(&settings, stop, false, first_admin)
            })
            .await??;
            create_admin_command(&pool, &database, credentials.username, credentials.password).await
        }
        Command::ResetAdminPassword {
            username,
            password,
            password_stdin,
        } => {
            reset_admin_password_command(
                &database,
                username,
                command_password(password, password_stdin, options.shutdown.subscribe()).await?,
            )
            .await
        }
        Command::ResetAdminPasswordInteractive { username } => {
            let settings = settings.clone();
            let stop = options.shutdown.subscribe();
            let password = tokio::task::spawn_blocking(move || {
                let input = terminal::input::Input::open(stop)?;
                prompt_password(&input, &settings)
            })
            .await??;
            reset_admin_password_command(&database, username, password).await
        }
        Command::SeedDemo => {
            if !has_explicit_data_dir {
                anyhow::bail!("seed-demo requires an explicit --data-dir under target/debug");
            }
            let pool = db::connect(&paths.database_path).await?;
            migrate_database(&pool).await?;
            let report = demo_seed::seed(&pool, &paths, &settings, &paths.settings_path).await?;
            stdout_line(format_args!("{report}"))?;
            Ok(())
        }
        Command::Backup { include_tor_keys } => backup_command(&paths, include_tor_keys),
        Command::VerifyBackup {
            archive,
            include_tor_keys,
        } => {
            let report = backup::verify_backup(&paths, &archive, include_tor_keys)?;
            stdout_line(format_args!(
                "Backup verified without replacing live data: {} files, {} bytes, database and media paths rehearsed for RustPost {}. Assets {}. Tor keys {}.",
                report.files,
                report.bytes,
                db::CURRENT_RELEASE,
                if report.assets_checked {
                    "selected"
                } else {
                    "skipped"
                },
                if report.tor_keys_checked {
                    "selected"
                } else {
                    "skipped"
                }
            ))?;
            Ok(())
        }
        Command::Restore {
            archive,
            include_tor_keys,
        } => restore_command(&paths, &archive, include_tor_keys),
        Command::Serve => server::run_server(paths, settings, options).await,
    }
}

async fn check_command(
    paths: &runtime::RuntimePaths,
    settings: &config::Settings,
) -> anyhow::Result<()> {
    let ffmpeg = crate::ffmpeg::probe(&settings.media).await;
    let tor_status = tor::validate_startup(&settings.tor);
    let database_schema = check_database(paths)?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_check(paths, settings, &ffmpeg, &tor_status, &database_schema)
    ))?;
    if matches!(
        database_schema,
        terminal::DatabaseSchemaStatus::Unreadable { .. }
            | terminal::DatabaseSchemaStatus::Present {
                compatible: false,
                ..
            }
    ) {
        anyhow::bail!("database check failed; database is unreadable or incompatible");
    }
    Ok(())
}

fn check_database(paths: &runtime::RuntimePaths) -> anyhow::Result<terminal::DatabaseSchemaStatus> {
    let _lease = runtime::layout::inspection_lease(paths)?;
    let layout = runtime::layout::inspect_only(paths)?;
    if layout == runtime::layout::Layout::Legacy {
        stderr_raw(format_args!(
            "[INFO] checking a private copy of the legacy database; serve will relocate it into db/\n"
        ));
    } else if !paths.database_path.try_exists()? {
        return Ok(terminal::DatabaseSchemaStatus::Missing);
    }
    let copy = runtime::layout::private_directory(&std::env::temp_dir(), "rustpost-check-")?;
    let private = runtime::layout::inspection_copy(paths, copy.path())?;
    Ok(database_schema_status(&private))
}

fn database_schema_status(path: &std::path::Path) -> terminal::DatabaseSchemaStatus {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return terminal::DatabaseSchemaStatus::Missing;
        }
        Err(error) => {
            return terminal::DatabaseSchemaStatus::Unreadable {
                error: error.to_string(),
            };
        }
        Ok(meta) if !meta.is_file() => {
            return terminal::DatabaseSchemaStatus::Unreadable {
                error: "database is not a regular file".to_owned(),
            };
        }
        Ok(_) => {}
    }
    match db::schema_report_from_path(path) {
        Ok(report) if report.is_compatible() => terminal::DatabaseSchemaStatus::Present {
            version: report.version(),
            compatible: true,
            summary: report.summary(),
        },
        Ok(report) => match db::adoptable_schema_summary_from_path(path) {
            Ok(Some(summary)) => terminal::DatabaseSchemaStatus::Adoptable { summary },
            Ok(None) => terminal::DatabaseSchemaStatus::Present {
                version: report.version(),
                compatible: false,
                summary: report.summary(),
            },
            Err(error) => terminal::DatabaseSchemaStatus::Unreadable {
                error: error.to_string(),
            },
        },
        Err(error) => terminal::DatabaseSchemaStatus::Unreadable {
            error: error.to_string(),
        },
    }
}

struct AdminDatabase<'a> {
    paths: &'a runtime::RuntimePaths,
    settings: &'a config::Settings,
}

async fn open_database(paths: &runtime::RuntimePaths) -> anyhow::Result<db::SqlitePool> {
    let pool = db::connect(&paths.database_path).await?;
    migrate_database(&pool).await?;
    Ok(pool)
}

async fn create_admin_command(
    pool: &db::SqlitePool,
    database: &AdminDatabase<'_>,
    username: String,
    password: Zeroizing<String>,
) -> anyhow::Result<()> {
    admin::create_admin(pool, database.settings, &username, &password).await?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_command_success(
            "RustPost admin created",
            &[
                terminal::row("Username", username),
                terminal::row(
                    "Next command",
                    terminal::instance_command(database.paths, "serve"),
                ),
            ],
        )
    ))?;
    Ok(())
}

async fn reset_admin_password_command(
    database: &AdminDatabase<'_>,
    username: String,
    password: Zeroizing<String>,
) -> anyhow::Result<()> {
    let pool = db::connect(&database.paths.database_path).await?;
    migrate_database(&pool).await?;
    admin::reset_admin_password(&pool, database.settings, &username, &password).await?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_command_success(
            "RustPost admin password reset",
            &[
                terminal::row("Username", username),
                terminal::row("Next command", "sign in with the new password"),
            ],
        )
    ))?;
    Ok(())
}

fn backup_command(paths: &runtime::RuntimePaths, include_tor_keys: bool) -> anyhow::Result<()> {
    let archive = backup::create_backup(paths, include_tor_keys)?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_command_success(
            "RustPost backup created",
            &[
                terminal::row("Archive", archive.display().to_string()),
                terminal::row(
                    "Tor keys",
                    if include_tor_keys {
                        "included"
                    } else {
                        "excluded"
                    },
                ),
            ],
        )
    ))?;
    Ok(())
}

fn restore_command(
    paths: &runtime::RuntimePaths,
    archive: &std::path::Path,
    include_tor_keys: bool,
) -> anyhow::Result<()> {
    let report = backup::restore_backup(paths, archive, include_tor_keys)?;
    stdout_raw(format_args!(
        "{}",
        terminal::render_command_success(
            "RustPost restore completed",
            &[
                terminal::row("Archive", archive.display().to_string()),
                terminal::row("Data directory", paths.data_dir.display().to_string()),
                terminal::row(
                    "Database",
                    format!("compatible with RustPost {}", db::CURRENT_RELEASE)
                ),
                terminal::row(
                    "Pre-restore safety backup",
                    report.pre_restore_backup.map_or_else(
                        || "not created".to_owned(),
                        |path| path.display().to_string()
                    ),
                ),
                terminal::row(
                    "Assets",
                    if report.assets_restored {
                        "restored"
                    } else {
                        "skipped"
                    }
                ),
                terminal::row(
                    "Tor keys",
                    if report.tor_keys_restored {
                        "restored"
                    } else {
                        "skipped"
                    },
                ),
            ],
        )
    ))?;
    Ok(())
}

async fn command_password(
    password: Option<String>,
    from_stdin: bool,
    shutdown: watch::Receiver<bool>,
) -> anyhow::Result<Zeroizing<String>> {
    if from_stdin {
        // A cancelled pipe read must not pin a Tokio blocking worker at exit.
        // This input-only OS thread ends on EOF or process exit; it owns no DB
        // operation or terminal mutation.
        let (sender, receiver) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("rustpost-secret-input".to_owned())
            .spawn(move || {
                let _ = sender.send(terminal::input::password_stdin());
            })?;
        return tokio::select! { value = receiver => value.context("password input reader stopped")?, () = wait_for_shutdown(shutdown) => anyhow::bail!("password input cancelled") };
    }
    password
        .map(Zeroizing::new)
        .context("provide --password-stdin or a password argument")
}
