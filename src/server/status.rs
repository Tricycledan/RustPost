//! Listener state and per-instance request counters shared with the console.
//! Local readiness is probed independently of the listener phase and Tor publication.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::{backup, config::RuntimePaths, db::SqlitePool};

#[derive(Debug, Clone, Copy)]
pub enum Phase {
    Starting(&'static str),
    Listening,
    Stopping,
    Stopped,
    Failed(&'static str),
}
impl Phase {
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Starting(stage) => format!("[STARTING] {stage}"),
            Self::Listening => "[READY] listener bound; external health unverified".to_owned(),
            Self::Stopping => {
                "[STOPPING] draining HTTP and admitted backup/maintenance work".to_owned()
            }
            Self::Stopped => "[STOPPED]".to_owned(),
            Self::Failed(reason) => format!("[FAILED] {reason}"),
        }
    }
}
#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub phase: Phase,
    pub clearnet: Option<SocketAddr>,
    pub onion_target: Option<SocketAddr>,
}
impl Default for ServiceStatus {
    fn default() -> Self {
        Self {
            phase: Phase::Starting("opening database"),
            clearnet: None,
            onion_target: None,
        }
    }
}
pub type Live = Arc<Mutex<ServiceStatus>>;

pub fn phase(live: &Live, phase: Phase) {
    // A specific failure must survive shutdown and the final generic error.
    if let Ok(mut state) = live.lock()
        && !matches!(state.phase, Phase::Failed(_))
    {
        state.phase = phase;
    }
}

pub(super) async fn is_ready(pool: &SqlitePool, paths: &RuntimePaths) -> bool {
    if backup::operation_in_progress(paths) {
        return false;
    }
    let Ok(_lease) = crate::runtime::snapshot_lease(paths, false) else {
        return false;
    };
    let check = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        pool.call(|conn| {
            let value: i64 = conn.query_row("SELECT 1", [], |r| r.get(0))?;
            anyhow::ensure!(value == 1, "database unavailable");
            Ok(())
        }),
    )
    .await;
    matches!(check, Ok(Ok(())))
}

#[derive(Default)]
pub struct Requests {
    total: AtomicU64,
    in_flight: AtomicU64,
    server_errors: AtomicU64,
}
impl Requests {
    pub(crate) fn begin(self: &Arc<Self>) -> InFlight {
        self.total.fetch_add(1, Ordering::Relaxed);
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        InFlight(self.clone())
    }

    pub(crate) fn record_server_error(&self) {
        self.server_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn summary(&self) -> String {
        format!(
            "HTTP handlers: total {} | in-flight {} | 5xx responses {}",
            self.total.load(Ordering::Relaxed),
            self.in_flight.load(Ordering::Relaxed),
            self.server_errors.load(Ordering::Relaxed)
        )
    }
}
pub struct InFlight(Arc<Requests>);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}
