use std::fmt::Write as _;
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use anyhow::Error;

use crate::{config, ffmpeg, runtime, tor};

pub(crate) mod input;
pub(crate) mod prompts;
pub(crate) mod session;

const RULE: &str = "------------------------------------------------------------";

#[derive(Debug, Clone, Copy)]
pub enum Status {
    Ok,
    Warn,
    Pending,
    Off,
    Failed,
}

impl Status {
    const fn label(self) -> &'static str {
        match self {
            Self::Ok => "[OK]",
            Self::Warn => "[WARN]",
            Self::Pending => "[PENDING]",
            Self::Off => "[DISABLED]",
            Self::Failed => "[FAILED]",
        }
    }
}

#[derive(Debug)]
pub struct StartupDashboard<'a> {
    pub paths: &'a runtime::RuntimePaths,
    pub settings_path: &'a Path,
    pub settings: &'a config::Settings,
    pub schema_version: Option<i64>,
    pub schema_compatible: bool,
    pub schema_summary: &'a str,
    pub admin_count: i64,
    pub user_count: i64,
    pub post_count: i64,
    pub ffmpeg: &'a ffmpeg::FfmpegStatus,
    pub tor_status: &'a tor::TorStatus,
    pub onion_target: Option<SocketAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseSchemaStatus {
    Missing,
    Adoptable {
        summary: String,
    },
    Present {
        version: Option<i64>,
        compatible: bool,
        summary: String,
    },
    Unreadable {
        error: String,
    },
}

/// Legacy one-time snapshot. This does not establish listener readiness or freshness.
#[must_use]
pub fn render_startup_dashboard(input: &StartupDashboard<'_>) -> String {
    let mut out = String::with_capacity(1_800);
    push_header(&mut out, "RustPost");
    push_section(
        &mut out,
        "Status",
        &[
            row("Version", env!("CARGO_PKG_VERSION")),
            row("Database", schema_status_value(input)),
            row(
                "Server",
                status_value(Status::Pending, &bind_address(&input.settings.server)),
            ),
            row(
                "Admin",
                if input.admin_count > 0 {
                    status_value(Status::Ok, "present")
                } else {
                    status_value(Status::Warn, "not created")
                },
            ),
            row(
                "Registration",
                enabled_label(input.settings.accounts.registration_enabled),
            ),
            row(
                "Anonymous posting",
                enabled_label(input.settings.accounts.anonymous_mode_enabled),
            ),
            row("Users", input.user_count.to_string()),
            row("Posts", input.post_count.to_string()),
        ],
    );
    push_section(
        &mut out,
        "Endpoints",
        &endpoint_rows(input.settings, input.tor_status, input.onion_target),
    );
    push_section(
        &mut out,
        "Storage",
        &[
            row("Data directory", display(input.paths.data_dir.as_path())),
            row("Settings", display(input.settings_path)),
            row("Database", display(input.paths.database_path.as_path())),
            row("Uploads", display(input.paths.uploads_originals.as_path())),
            row("Media", display(input.paths.uploads_images.as_path())),
            row("Logs", display(input.paths.logs_dir.as_path())),
            row("Backups", display(input.paths.backups_dir.as_path())),
        ],
    );
    push_section(
        &mut out,
        "Services",
        &[
            row("Tor", tor_status_value(input.settings, input.tor_status)),
            row("FFmpeg", ffmpeg_status_value(input.ffmpeg)),
        ],
    );
    push_section(&mut out, "Next commands", &next_command_rows(input));
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_check(
    paths: &runtime::RuntimePaths,
    settings: &config::Settings,
    ffmpeg: &ffmpeg::FfmpegStatus,
    tor_status: &tor::TorStatus,
    database_schema: &DatabaseSchemaStatus,
) -> String {
    let mut out = String::with_capacity(512);
    push_header(&mut out, "RustPost configuration check");
    push_section(
        &mut out,
        "Result",
        &[
            row("Configuration", status_value(Status::Ok, "valid")),
            row("Database", database_schema_status_value(database_schema)),
            row("Bind address", bind_address(&settings.server)),
            row("Public URL", public_url(settings)),
            row(
                "Registration",
                enabled_label(settings.accounts.registration_enabled),
            ),
            row(
                "Anonymous posting",
                enabled_label(settings.accounts.anonymous_mode_enabled),
            ),
            row(
                "Tor",
                if settings.tor.enabled {
                    "[CONFIGURED] not started by check; publication/reachability unverified"
                        .to_owned()
                } else {
                    tor_status_value(settings, tor_status)
                },
            ),
            row("FFmpeg", ffmpeg_status_value(ffmpeg)),
        ],
    );
    push_section(
        &mut out,
        "Next commands",
        &[row("Start server", instance_command(paths, "serve"))],
    );
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_init(paths: &runtime::RuntimePaths, settings_path: &Path) -> String {
    let mut out = String::with_capacity(384);
    push_header(&mut out, "RustPost initialized");
    push_section(
        &mut out,
        "Paths",
        &[
            row("Data directory", display(paths.data_dir.as_path())),
            row("Settings", display(settings_path)),
            row("Database", display(paths.database_path.as_path())),
            row("Uploads", display(paths.uploads_originals.as_path())),
            row("Logs", display(paths.logs_dir.as_path())),
            row("Backups", display(paths.backups_dir.as_path())),
        ],
    );
    push_section(
        &mut out,
        "Next commands",
        &[
            row(
                "Create admin",
                instance_command(paths, "create-admin-interactive"),
            ),
            row("Start server", instance_command(paths, "serve")),
        ],
    );
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_command_success(title: &str, rows: &[Row]) -> String {
    let mut out = String::with_capacity(512);
    push_header(&mut out, title);
    push_section(&mut out, "Result", rows);
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_first_admin_setup(paths: &runtime::RuntimePaths) -> String {
    let mut out = String::with_capacity(512);
    push_header(&mut out, "Create admin account");
    push_section(
        &mut out,
        "Setup",
        &[
            row("Why", "no admin account exists"),
            row("Data directory", display(paths.data_dir.as_path())),
            row("Password input", "hidden; Ctrl-C/Esc cancels"),
        ],
    );
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_first_admin_non_interactive(paths: &runtime::RuntimePaths) -> String {
    let mut out = String::with_capacity(640);
    push_header(&mut out, "RustPost first admin required");
    push_section(
        &mut out,
        "Setup",
        &[
            row("Status", "no admin account exists"),
            row("Input", "terminal stdin/stderr unavailable; setup skipped"),
            row(
                "Create admin",
                instance_command(paths, "create-admin-interactive"),
            ),
            row(
                "Alternative",
                instance_command(paths, "create-admin USERNAME --password-stdin"),
            ),
        ],
    );
    out.push_str(RULE);
    out.push('\n');
    out
}

#[must_use]
pub fn render_error(error: &Error) -> String {
    let mut out = String::with_capacity(512);
    push_header(&mut out, error_title(error));
    push_section(&mut out, "Error", &[row("What failed", error.to_string())]);
    let mut sources = error.chain().skip(1).peekable();
    if sources.peek().is_some() {
        out.push_str("Caused by\n");
        for source in sources.take(8) {
            let _ = writeln!(out, "  - {}", display_text(&source.to_string()));
        }
        out.push('\n');
    }
    if let Some(next_step) = next_step_for_error(error) {
        push_section(&mut out, "Next step", &[row("Try", next_step)]);
    }
    out.push_str(RULE);
    out.push('\n');
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    label: String,
    value: String,
}

#[must_use]
pub fn row(label: impl Into<String>, value: impl Into<String>) -> Row {
    Row {
        label: display_text(&label.into()),
        value: display_text(&value.into()),
    }
}

fn push_header(out: &mut String, title: &str) {
    out.push_str(RULE);
    out.push('\n');
    let _ = writeln!(out, " {}", display_text(title));
    out.push_str(RULE);
    out.push('\n');
}

fn push_section(out: &mut String, title: &str, rows: &[Row]) {
    let label_width = rows.iter().map(|row| row.label.len()).max().unwrap_or(0);
    let _ = writeln!(out, "{}", display_text(title));
    for row in rows {
        let _ = writeln!(out, "  {:label_width$} : {}", row.label, row.value);
    }
    out.push('\n');
}

fn endpoint_rows(
    settings: &config::Settings,
    tor_status: &tor::TorStatus,
    onion_target: Option<SocketAddr>,
) -> Vec<Row> {
    let mut rows = vec![
        row(
            "Local URL",
            if settings.tor.tor_only {
                "[DISABLED] clearnet".to_owned()
            } else {
                local_http_url(&settings.server)
            },
        ),
        row("Public URL", public_url(settings)),
    ];
    if let Some(addr) = onion_target {
        rows.push(row("Onion target", format!("http://{addr}")));
    }
    match tor_status.onion_address() {
        Some(onion) => rows.push(row("Onion URL", format!("http://{onion}"))),
        None if settings.tor.enabled => rows.push(row("Onion URL", "pending")),
        None => {}
    }
    rows
}

fn next_command_rows(input: &StartupDashboard<'_>) -> Vec<Row> {
    let mut rows = Vec::with_capacity(3);
    if input.admin_count == 0 {
        rows.push(row(
            "Create admin",
            instance_command(input.paths, "create-admin-interactive"),
        ));
    }
    rows.push(row("Check config", instance_command(input.paths, "check")));
    rows.push(row("Stop server", "Press Ctrl-C"));
    rows
}

fn bind_address(settings: &config::ServerSettings) -> String {
    settings.listener_address().map_or_else(
        |_| "[UNAVAILABLE] invalid bind address".to_owned(),
        |addr| addr.to_string(),
    )
}

fn local_http_url(settings: &config::ServerSettings) -> String {
    let host = settings
        .host
        .parse::<IpAddr>()
        .map_or_else(|_| settings.host.clone(), local_host_for_bind);
    format!("http://{host}:{}", settings.port)
}

fn local_host_for_bind(addr: IpAddr) -> String {
    match addr {
        IpAddr::V4(addr) if addr.is_unspecified() => "127.0.0.1".to_owned(),
        IpAddr::V6(addr) if addr.is_unspecified() => "[::1]".to_owned(),
        IpAddr::V6(addr) => format!("[{addr}]"),
        IpAddr::V4(addr) => addr.to_string(),
    }
}

fn public_url(settings: &config::Settings) -> String {
    if settings.server.public_url.trim().is_empty() {
        "(not configured)".to_owned()
    } else {
        settings.server.public_url.clone()
    }
}

fn enabled_label(enabled: bool) -> String {
    if enabled {
        status_value(Status::Ok, "enabled")
    } else {
        status_value(Status::Off, "disabled")
    }
}

fn tor_status_value(settings: &config::Settings, tor_status: &tor::TorStatus) -> String {
    if !settings.tor.enabled {
        return status_value(Status::Off, "disabled");
    }
    if let Some(error) = tor_status.error() {
        return status_value(Status::Warn, &error);
    }
    if tor_status.running() {
        return status_value(Status::Ok, &tor_status.summary());
    }
    status_value(Status::Pending, &tor_status.summary())
}

fn ffmpeg_status_value(ffmpeg: &ffmpeg::FfmpegStatus) -> String {
    if ffmpeg.available && ffmpeg.error.is_none() {
        status_value(Status::Ok, &ffmpeg.summary())
    } else {
        status_value(Status::Warn, &ffmpeg.summary())
    }
}

fn schema_status_value(input: &StartupDashboard<'_>) -> String {
    if input.schema_compatible {
        status_value(Status::Ok, input.schema_summary)
    } else {
        status_value(Status::Warn, input.schema_summary)
    }
}

fn database_schema_status_value(status: &DatabaseSchemaStatus) -> String {
    match status {
        DatabaseSchemaStatus::Missing => status_value(Status::Pending, "not created yet"),
        DatabaseSchemaStatus::Adoptable { summary } => status_value(Status::Pending, summary),
        DatabaseSchemaStatus::Present {
            compatible,
            summary,
            ..
        } => {
            if *compatible {
                status_value(Status::Ok, summary)
            } else {
                status_value(Status::Failed, summary)
            }
        }
        DatabaseSchemaStatus::Unreadable { error } => {
            status_value(Status::Failed, &format!("unreadable; {error}"))
        }
    }
}

fn status_value(status: Status, value: &str) -> String {
    format!("{} {value}", status.label())
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

fn next_step_for_error(error: &Error) -> Option<&'static str> {
    let text = error_text(error);
    if text.contains("address already in use") || text.contains("os error 48") {
        return Some("stop the process using this port or change server.port in settings.toml");
    }
    if text.contains("permission denied") {
        return Some("check the data directory permissions and run RustPost as the owning user");
    }
    if text.contains("settings") || text.contains("toml") || text.contains("config") {
        return Some("review settings.toml for the field named in the error");
    }
    None
}

fn error_title(error: &Error) -> &'static str {
    let text = error_text(error);
    if text.contains("bind rustpost server") || text.contains("tor onion service startup") {
        "RustPost startup failed"
    } else {
        "RustPost command failed"
    }
}

fn error_text(error: &Error) -> String {
    error
        .chain()
        .take(8)
        .map(|source| display_text(&source.to_string()))
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase()
}

/// One bounded, Unicode-safe display boundary. Controls are visible tokens,
/// rather than deleted bytes which could concatenate unrelated identifiers.
#[must_use]
pub fn display_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(1024));
    for (index, ch) in value.chars().enumerate() {
        if index == 512 {
            out.push_str(" [truncated]");
            break;
        }
        if ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            let _ = write!(out, "<U+{:04X}>", u32::from(ch));
        } else {
            out.push(ch);
        }
    }
    out
}

/// Suggestions retain the effective executable, data and configuration paths.
/// POSIX sh on Unix; PowerShell on Windows. No secret is ever an argument.
#[must_use]
pub fn instance_command(paths: &runtime::RuntimePaths, command: &str) -> String {
    let Ok(exe) = std::env::current_exe() else {
        return "[UNAVAILABLE] executable path".to_owned();
    };
    let values = [&exe, &paths.data_dir, &paths.settings_path];
    let mut quoted = Vec::new();
    for path in values {
        let Some(value) = path.to_str() else {
            return "[UNAVAILABLE] command path is not Unicode".to_owned();
        };
        if value.len() > 2048 || display_text(value) != value {
            return "[UNAVAILABLE] command path contains controls or exceeds the display limit"
                .to_owned();
        }
        #[cfg(windows)]
        {
            let mut literal = String::with_capacity(value.len() + 2);
            literal.push('\'');
            for ch in value.chars() {
                // PowerShell treats the typographic single quotes as delimiters too.
                if matches!(ch, '\'' | '\u{2018}'..='\u{201b}') {
                    literal.push(ch);
                }
                literal.push(ch);
            }
            literal.push('\'');
            quoted.push(literal);
        }
        #[cfg(not(windows))]
        quoted.push(format!("'{}'", value.replace('\'', "'\"'\"'")));
    }
    #[cfg(windows)]
    let prefix = "& ";
    #[cfg(not(windows))]
    let prefix = "";
    let suggestion = format!(
        "{prefix}{} --data-dir {} --config {} {command}",
        quoted[0], quoted[1], quoted[2]
    );
    if suggestion.chars().count() > 512 {
        "[UNAVAILABLE] command exceeds display limit; pass effective --data-dir and --config separately".to_owned()
    } else {
        suggestion
    }
}

/// ASCII fallback keeps Unicode values explicit instead of guessing a transliteration.
#[must_use]
pub fn ascii_text(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let _ = write!(out, "<U+{:04X}>", u32::from(ch));
        }
    }
    out
}

pub(crate) fn stdout_line(args: std::fmt::Arguments<'_>) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_fmt(args)?;
    stdout.write_all(b"\n")?;
    Ok(())
}

pub(crate) fn stdout_raw(args: std::fmt::Arguments<'_>) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_fmt(args)?;
    stdout.flush()?;
    Ok(())
}

pub(crate) fn stderr_raw(args: std::fmt::Arguments<'_>) {
    let mut stderr = std::io::stderr().lock();
    let _write_result = stderr.write_fmt(args);
}
