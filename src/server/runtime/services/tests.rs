//! Exercise the real HTTP supervisor and instance lease without OS signals.

use super::*;
use crate::server::runtime::{ServerOptions, run_server, wait_for_shutdown};
use anyhow::Context as _;
use std::cell::Cell;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::oneshot;
use tokio::time::timeout;
use tracing::instrument::WithSubscriber as _;

tokio::task_local! {
    static INJECT: Cell<Option<(Workers, oneshot::Sender<status::Live>)>>;
}

pub(super) fn injected(context: &console::Context) -> Option<Workers> {
    let (workers, started) = INJECT.try_with(Cell::take).ok()??;
    let _ = started.send(context.live.clone());
    Some(workers)
}

async fn check_ready(live: &status::Live) -> anyhow::Result<()> {
    let address = live
        .lock()
        .ok()
        .and_then(|state| state.clearnet)
        .context("listener")?;
    let mut client = tokio::net::TcpStream::connect(address).await?;
    let request =
        format!("GET /health/ready HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    client.write_all(request.as_bytes()).await?;
    let mut response = String::new();
    client.read_to_string(&mut response).await?;
    assert!(response.contains(r#"{"status":"ready"}"#));
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Early,
    Cancel,
    Stop,
    CancelDuringStop,
}

fn controlled_workers(
    target: Worker,
    exit: &watch::Sender<bool>,
    drain: &watch::Sender<bool>,
) -> (Workers, tokio::task::AbortHandle) {
    let worker = |role| {
        let gate = if target == role { exit } else { drain };
        tokio::spawn(wait_for_shutdown(gate.subscribe()))
    };
    let workers = Workers {
        backup: worker(Worker::Backup),
        maintenance: worker(Worker::Maintenance),
        publication: worker(Worker::Publication),
        media: worker(Worker::Media),
    };
    let victim = match target {
        Worker::Backup => &workers.backup,
        Worker::Maintenance => &workers.maintenance,
        Worker::Publication => &workers.publication,
        Worker::Media => &workers.media,
    }
    .abort_handle();
    (workers, victim)
}

async fn exercise(target: Worker, mode: Exit) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = crate::runtime::RuntimePaths::from_data_dir(dir.path().join("instance"));
    paths.ensure()?;
    let mut settings = crate::config::Settings::default();
    settings.server.host = "127.0.0.1".into();
    settings.server.port = 0;
    settings.admin.create_admin_on_first_boot = false;
    settings.media.ffmpeg_path = dir.path().join("unused").to_string_lossy().into_owned();
    let (shutdown, _) = watch::channel(false);
    let logs = crate::logging::Logs::default();
    let options = ServerOptions {
        console: console::Mode::Off,
        ascii: true,
        shutdown: shutdown.clone(),
        logs: logs.clone(),
    };
    let (exit, _) = watch::channel(false);
    let (drain, _) = watch::channel(false);
    let (workers, victim) = controlled_workers(target, &exit, &drain);
    let handles = [
        &workers.backup,
        &workers.maintenance,
        &workers.publication,
        &workers.media,
    ]
    .map(JoinHandle::abort_handle);
    let (start, ready) = oneshot::channel();
    let server = INJECT.scope(
        Cell::new(Some((workers, start))),
        run_server(paths.clone(), settings, options),
    );
    let task = tokio::spawn(server.with_subscriber(logs.test_subscriber()));
    let live = timeout(Duration::from_secs(10), ready).await??;
    timeout(Duration::from_secs(10), check_ready(&live)).await??;
    assert!(!*shutdown.borrow());
    // No yield between the operator stop and the selected task's completion.
    if matches!(mode, Exit::Stop | Exit::CancelDuringStop) {
        shutdown.send_replace(true);
    }
    if matches!(mode, Exit::Cancel | Exit::CancelDuringStop) {
        victim.abort();
    } else {
        exit.send_replace(true);
    }
    timeout(
        Duration::from_secs(10),
        wait_for_shutdown(shutdown.subscribe()),
    )
    .await?;
    let phase = || {
        live.lock()
            .map(|state| state.phase)
            .map_err(|_| anyhow::anyhow!("lifecycle lock"))
    };
    if matches!(mode, Exit::Early | Exit::Cancel) {
        assert!(matches!(phase()?, status::Phase::Failed(name) if name == target.name()));
        assert!(
            logs.snapshot()
                .lines
                .iter()
                .any(|line| line.contains(target.name()))
        );
    }
    // The remaining handles model work already admitted when the signal arrives.
    assert!(!task.is_finished());
    assert!(crate::runtime::acquire_server_lease(&paths).is_err());
    drain.send_replace(true);
    let result = timeout(Duration::from_secs(10), task).await??;
    logs.finish().await;
    let snapshot = logs.snapshot();
    let failures = snapshot
        .lines
        .iter()
        .filter(|line| line.contains("required service worker exited"));
    assert_eq!(failures.count(), usize::from(mode != Exit::Stop));
    assert!(handles.iter().all(tokio::task::AbortHandle::is_finished));
    crate::runtime::acquire_server_lease(&paths)?;
    if mode == Exit::Stop {
        result?;
        assert!(matches!(phase()?, status::Phase::Stopped));
    } else {
        let error = result.err().context("worker loss was ignored")?.to_string();
        assert!(error.contains(target.name()), "{error}");
        assert!(error.contains(if mode == Exit::Early {
            "returned before shutdown"
        } else {
            "cancelled"
        }));
        assert!(matches!(phase()?, status::Phase::Failed(name) if name == target.name()));
    }
    Ok(())
}

#[tokio::test]
async fn required_worker_exits_stop_serving_without_an_operator_signal() -> anyhow::Result<()> {
    for target in [
        Worker::Backup,
        Worker::Maintenance,
        Worker::Publication,
        Worker::Media,
    ] {
        exercise(target, Exit::Early).await?;
        exercise(target, Exit::Cancel).await?;
    }
    Ok(())
}

#[tokio::test]
async fn normal_stop_drains_admitted_work_and_observes_overlapping_failure() -> anyhow::Result<()> {
    exercise(Worker::Publication, Exit::Stop).await?;
    exercise(Worker::Media, Exit::CancelDuringStop).await
}
