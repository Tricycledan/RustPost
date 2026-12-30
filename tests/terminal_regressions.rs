//! Narrow regressions for externally observable audit failures.
use std::io::Write as _;
use std::process::{Command, Stdio};

use rustpost::{config, runtime::RuntimePaths, terminal};

#[test]
fn terminal_text_is_bounded_and_controls_remain_visible() {
    let input = "path\x1b]0;title\x07\r\n\t\u{0085}\u{202e}終😀e\u{301}";
    let output = terminal::display_text(input);
    assert!(!output.chars().any(char::is_control));
    assert!(output.contains("<U+001B>"));
    assert!(output.contains("<U+202E>"));
    assert!(output.contains("終😀e\u{301}"));
    assert!(terminal::display_text(&"😀".repeat(1_000_000)).ends_with(" [truncated]"));
}

#[test]
fn suggestions_quote_instance_paths_and_reject_controls() {
    let mut paths =
        RuntimePaths::from_data_dir("/tmp/path with 'quotes' $dollars `ticks`;終".into());
    paths.settings_path = "/tmp/custom settings.toml".into();
    let command = terminal::instance_command(&paths, "check");
    assert!(command.contains("--config"));
    assert!(command.contains("custom settings.toml"));
    #[cfg(unix)]
    assert!(command.contains("'\"'\"'"));
    paths.data_dir = "/tmp/unsafe\x1bpath".into();
    assert!(terminal::instance_command(&paths, "check").starts_with("[UNAVAILABLE]"));
}

fn cli(path: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustpost-cli"));
    command.arg("--data-dir").arg(path);
    command.env("TERM", "dumb").env_remove("NO_COLOR");
    command
}
fn fixture() -> anyhow::Result<(tempfile::TempDir, RuntimePaths)> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data with spaces"));
    assert!(cli(&paths.data_dir).arg("init").output()?.status.success());
    let mut settings = config::Settings::load(&paths.settings_path)?;
    "rustpost-deliberately-missing-ffmpeg".clone_into(&mut settings.media.ffmpeg_path);
    std::fs::write(&paths.settings_path, toml::to_string(&settings)?)?;
    Ok((dir, paths))
}

#[test]
fn corrupt_check_is_failure_and_missing_database_is_read_only() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let fresh = cli(&paths.data_dir).arg("check").output()?;
    assert!(fresh.status.success());
    assert!(!paths.database_path.exists());
    std::fs::write(&paths.database_path, b"not sqlite")?;
    let before = std::fs::read(&paths.database_path)?;
    let corrupt = cli(&paths.data_dir).arg("check").output()?;
    assert!(!corrupt.status.success());
    assert_eq!(std::fs::read(&paths.database_path)?, before);
    assert!(String::from_utf8_lossy(&corrupt.stdout).contains("unreadable"));
    assert!(!corrupt.stdout.contains(&0x1b));
    assert!(!corrupt.stderr.contains(&0x1b));
    Ok(())
}

#[test]
fn check_and_migration_identify_the_shared_release_format() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let open = || rusqlite::Connection::open(&paths.database_path);
    open()?.execute_batch(include_str!("fixtures/schema-v4.sql"))?;
    let before = std::fs::read(&paths.database_path)?;
    let release = concat!("v", env!("CARGO_PKG_VERSION"));

    let pending = cli(&paths.data_dir).arg("check").output()?;
    let summary = String::from_utf8_lossy(&pending.stdout);
    assert!(pending.status.success(), "{summary}");
    assert!(summary.contains("[PENDING] RustPost v1.0.0/v1.1.0 database format"));
    assert!(summary.contains(&format!("migration to RustPost {release}")));
    assert_eq!(std::fs::read(&paths.database_path)?, before);

    let migrated = cli(&paths.data_dir)
        .args(["create-admin", "auditadmin", "fixture-only-password"])
        .output()?;
    let diagnostics = String::from_utf8_lossy(&migrated.stderr);
    assert!(migrated.status.success(), "{diagnostics}");
    assert!(diagnostics.contains(&format!(
        "Migrated database from RustPost v1.0.0/v1.1.0 database format to RustPost {release}."
    )));

    let current = cli(&paths.data_dir).arg("check").output()?;
    assert!(current.status.success());
    assert!(
        String::from_utf8_lossy(&current.stdout)
            .contains(&format!("[OK] compatible with RustPost {release}"))
    );
    assert_eq!(
        rustpost::db::schema_version_from_connection(&open()?)?,
        rustpost::db::CURRENT_SCHEMA_VERSION
    );

    // An older ledger with newer tables is inconsistent, not a pending migration.
    open()?.execute("UPDATE schema_migrations SET version = 4", [])?;
    let inconsistent = cli(&paths.data_dir).arg("check").output()?;
    assert!(!inconsistent.status.success());
    Ok(())
}

#[test]
fn piped_secret_creates_admin_without_echo_or_argv_secret() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let secret = "audit-only-secret-382717";
    let mut child = cli(&paths.data_dir)
        .args(["create-admin", "auditadmin", "--password-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "{secret}")?;
    }
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
    assert!(cli(&paths.data_dir).arg("check").output()?.status.success());
    Ok(())
}

#[test]
fn piped_first_admin_can_use_admin_once() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let create = |username: &str| -> anyhow::Result<std::process::Output> {
        let mut child = cli(&paths.data_dir)
            .args(["create-admin", username, "--password-stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            writeln!(stdin, "fixture-only-password")?;
        }
        Ok(child.wait_with_output()?)
    };
    let first = create("admin")?;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stored = || -> rusqlite::Result<String> {
        rusqlite::Connection::open(&paths.database_path)?.query_row(
            "SELECT password_hash FROM users WHERE normalized_username = 'admin' AND is_admin = 1",
            [],
            |row| row.get(0),
        )
    };
    let hash = stored()?;
    assert!(!create("admin")?.status.success());
    assert_eq!(stored()?, hash);
    // Later administrators are still created normally under other names.
    assert!(create("second-admin")?.status.success());
    Ok(())
}

#[test]
fn redirected_interactive_setup_fails_cleanly_without_controls() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let output = cli(&paths.data_dir)
        .arg("create-admin-interactive")
        .stdin(Stdio::null())
        .output()?;
    assert!(!output.status.success());
    assert!(!output.stdout.contains(&0x1b));
    assert!(!output.stderr.contains(&0x1b));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--password-stdin"));
    assert!(!paths.database_path.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn exact_suggestion_executes_with_custom_config_and_shell_metacharacters() -> anyhow::Result<()> {
    let (_dir, mut paths) = fixture()?;
    let original_settings = std::fs::read(&paths.settings_path)?;
    paths.settings_path = paths
        .data_dir
        .parent()
        .ok_or_else(|| anyhow::anyhow!("fixture parent"))?
        .join("custom ' $ ` ; 終.toml");
    std::fs::write(&paths.settings_path, original_settings)?;
    let command = terminal::instance_command(&paths, "check");
    // current_exe() in this test is the test harness, so replace only the
    // executable's separately quoted argument with the actual CLI binary.
    let harness = std::env::current_exe()?;
    let harness = format!(
        "'{}'",
        harness.display().to_string().replace('\'', "'\"'\"'")
    );
    let executable = format!(
        "'{}'",
        env!("CARGO_BIN_EXE_rustpost-cli").replace('\'', "'\"'\"'")
    );
    let command = command.replacen(&harness, &executable, 1);
    let output = Command::new("/bin/sh").args(["-c", &command]).output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.contains(&0x1b));
    Ok(())
}

#[cfg(windows)]
#[test]
fn powershell_suggestion_executes_with_typographic_quotes() -> anyhow::Result<()> {
    use base64::Engine as _;

    let (dir, fixture_paths) = fixture()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data ’ ‘ ‚ ‛ ' $ ` ; 終"));
    std::fs::rename(&fixture_paths.data_dir, &paths.data_dir)?;
    let command = terminal::instance_command(&paths, "check");
    // Keep the exact suggested arguments and swap the harness executable for the CLI.
    let (_, arguments) = command
        .split_once(" --data-dir ")
        .ok_or_else(|| anyhow::anyhow!("missing PowerShell suggestion: {command}"))?;
    let exe = env!("CARGO_BIN_EXE_rustpost-cli");
    let command = format!("& $env:RUSTPOST_TEST_EXE --data-dir {arguments}; exit $LASTEXITCODE");
    let encoded = base64::engine::general_purpose::STANDARD.encode(
        command
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .env("RUSTPOST_TEST_EXE", exe)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.contains(&0x1b));
    Ok(())
}

#[test]
fn closed_result_pipe_exits_cleanly() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut child = cli(directory.path())
        .arg("init")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    let output = child.wait_with_output()?;
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("command failed"));
    Ok(())
}

struct ServerProcess(std::process::Child);

impl ServerProcess {
    fn stop(&mut self) -> std::io::Result<()> {
        if self.0.try_wait()?.is_none() {
            self.0.kill()?;
            self.0.wait()?;
        }
        Ok(())
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn start_local_server(
    paths: &RuntimePaths,
) -> anyhow::Result<(ServerProcess, std::net::SocketAddr)> {
    let port_reservation = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = port_reservation.local_addr()?;
    let mut settings = config::Settings::load(&paths.settings_path)?;
    settings.server.port = address.port();
    std::fs::write(&paths.settings_path, toml::to_string(&settings)?)?;
    drop(port_reservation);
    let child = cli(&paths.data_dir)
        .args(["--console", "off", "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok((ServerProcess(child), address))
}

fn local_server_ready(address: std::net::SocketAddr) -> bool {
    use std::io::Read as _;
    use std::net::TcpStream;
    use std::time::Duration;

    let deadline = Duration::from_millis(300);
    let check = || -> std::io::Result<bool> {
        let mut connection = TcpStream::connect_timeout(&address, deadline)?;
        connection.set_read_timeout(Some(deadline))?;
        connection.set_write_timeout(Some(deadline))?;
        write!(
            connection,
            "GET /health/ready HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        connection.read_to_string(&mut response)?;
        Ok(response.split_whitespace().nth(1) == Some("200")
            && response.contains(r#"{"status":"ready"}"#))
    };
    check().unwrap_or(false)
}

fn wait_for_local_server(
    server: &mut ServerProcess,
    condition: impl Fn() -> bool,
) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        anyhow::ensure!(
            server.0.try_wait()?.is_none(),
            "disposable server stopped unexpectedly"
        );
        if condition() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    anyhow::bail!("timed out waiting on the disposable server")
}

#[test]
fn serve_restart_recovers_both_pending_media_journal_locations() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let admin = cli(&paths.data_dir)
        .args(["create-admin", "auditadmin", "fixture-only-password"])
        .output()?;
    assert!(
        admin.status.success(),
        "{}",
        String::from_utf8_lossy(&admin.stderr)
    );

    let (mut first, address) = start_local_server(&paths)?;
    wait_for_local_server(&mut first, || local_server_ready(address))?;
    first.stop()?;

    let journal_dir = paths.data_dir.join("state").join("media-deletion");
    std::fs::create_dir_all(&journal_dir)?;
    let legacy_file = paths.uploads_originals.join("legacy.png");
    let durable_file = paths.uploads_images.join("durable.webp");
    let legacy = paths
        .tmp_dir
        .join("pending-media-deletion-101-legacy.journal");
    let durable = journal_dir.join("pending-media-deletion-102-durable.journal");
    let malformed = journal_dir.join("pending-media-deletion-malformed.journal");
    let unrelated = paths.uploads_images.join("unrelated.webp");
    for (media, record, id) in [(&legacy_file, &legacy, 101), (&durable_file, &durable, 102)] {
        std::fs::write(media, b"disposable")?;
        std::fs::write(record, format!("{id}\n{}\n", media.display()))?;
    }
    std::fs::write(&malformed, b"not a numeric owner id")?;
    std::fs::write(&unrelated, b"leave this intact")?;

    let (mut restarted, address) = start_local_server(&paths)?;
    wait_for_local_server(&mut restarted, || {
        local_server_ready(address) && !legacy.exists() && !durable.exists()
    })?;
    assert!(!legacy_file.exists());
    assert!(!durable_file.exists());
    assert_eq!(std::fs::read(&malformed)?, b"not a numeric owner id");
    assert_eq!(std::fs::read(&unrelated)?, b"leave this intact");
    restarted.stop()?;
    assert!(cli(&paths.data_dir).arg("check").output()?.status.success());
    Ok(())
}

#[test]
fn legacy_check_and_verify_do_not_relocate_or_create_sidecars() -> anyhow::Result<()> {
    let (_dir, paths) = fixture()?;
    let legacy = paths.data_dir.join("app.sqlite3");
    let conn = rusqlite::Connection::open(&legacy)?;
    conn.execute_batch(include_str!("fixtures/schema-v4.sql"))?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    drop(conn);
    let bytes = std::fs::read(&legacy)?;
    let check = cli(&paths.data_dir).arg("check").output()?;
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(String::from_utf8_lossy(&check.stdout).contains("[PENDING]"));
    let missing = paths.data_dir.join("missing.tar");
    let verify = cli(&paths.data_dir)
        .arg("verify-backup")
        .arg(missing)
        .output()?;
    assert!(!verify.status.success());
    assert_eq!(std::fs::read(&legacy)?, bytes);
    assert!(!paths.database_path.exists());
    assert!(!paths.data_dir.join("app.sqlite3-wal").exists());
    assert!(!paths.data_dir.join("app.sqlite3-shm").exists());
    let init = cli(&paths.data_dir).arg("init").output()?;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(!legacy.exists());
    assert!(cli(&paths.data_dir).arg("check").output()?.status.success());
    assert_eq!(std::fs::read(&paths.database_path)?, bytes);
    assert!(!paths.database_sidecar_path("wal").exists());
    assert!(!paths.database_sidecar_path("shm").exists());
    Ok(())
}
