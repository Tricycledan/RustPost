use chrono::Utc;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use crate::db::SqlitePool;

#[cfg(test)]
mod tests;

const PERSISTENT_HISTORY: &str = "main.rate_limit_events";
const PRIVATE_HISTORY: &str = "temp.private_rate_limit_events";

pub(crate) fn initialize_private_history(conn: &Connection) -> anyhow::Result<()> {
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.execute_batch(
        "CREATE TEMP TABLE private_rate_limit_events (
             scope TEXT NOT NULL, actor TEXT NOT NULL, created_at TEXT NOT NULL
         );
         CREATE INDEX temp.idx_private_rate_limit_history
             ON private_rate_limit_events(scope, actor, created_at);
         CREATE INDEX temp.idx_private_rate_limit_expiration
             ON private_rate_limit_events(scope, created_at);",
    )?;
    Ok(())
}

pub(crate) fn purge_legacy_private_history(conn: &Connection) -> anyhow::Result<usize> {
    Ok(conn.execute(
        "DELETE FROM main.rate_limit_events
         WHERE scope IN ('failed_login', 'registration', 'anonymous_post')
           AND (actor GLOB 'ip:*' OR actor GLOB 'tor-login:*')",
        [],
    )?)
}

fn history_for(actor: &str) -> &'static str {
    if actor.starts_with("ip:") || actor.starts_with("tor-login:") {
        PRIVATE_HISTORY
    } else {
        PERSISTENT_HISTORY
    }
}

#[derive(Debug, thiserror::Error)]
#[error("rate limit exceeded; try again later")]
pub struct LimitExceeded;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CheckFailure {
    #[error("rate limit storage is unavailable")]
    Unavailable,
    #[error("the rate limit window does not match its scope")]
    InvalidWindow,
}

// A failure to open, query or commit the store must never grant admission.
// Keep the source for diagnostics, with a safe, typed outer error.
fn check_error(error: anyhow::Error) -> anyhow::Error {
    if error.is::<LimitExceeded>() || error.is::<CheckFailure>() {
        error
    } else {
        error.context(CheckFailure::Unavailable)
    }
}

pub struct Limit {
    pub scope: Scope,
    pub actor: String,
    pub max_events: i64,
    /// Kept for existing struct literals. Must match the scope policy.
    pub window_secs: i64,
}

impl Limit {
    #[must_use]
    pub const fn new(scope: Scope, actor: String, max_events: i64) -> Self {
        Self {
            scope,
            actor,
            max_events,
            window_secs: scope.window_secs(),
        }
    }

    /// An early rejection is useful before reading an archive or checking
    /// credentials. This neither reserves a slot nor replaces atomic admission.
    pub(crate) async fn preflight(self, pool: &SqlitePool) -> anyhow::Result<Self> {
        pool.call(move |conn| {
            self.check_at(conn, Utc::now().timestamp())?;
            Ok(self)
        })
        .await
        .map_err(check_error)
    }

    pub(crate) async fn check_and_record(self, pool: &SqlitePool) -> anyhow::Result<()> {
        pool.call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            check_in_transaction(&tx, &self)?;
            tx.commit()?;
            Ok(())
        })
        .await
        .map_err(check_error)
    }

    fn check_at(&self, conn: &Connection, now: i64) -> anyhow::Result<()> {
        let window = self.scope.window_secs();
        if self.window_secs != window {
            return Err(CheckFailure::InvalidWindow.into());
        }
        // Nonpositive budgets deliberately block the action in the admin UI.
        if self.max_events <= 0 {
            return Err(LimitExceeded.into());
        }
        let history = history_for(&self.actor);
        let count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM {history} WHERE scope=? AND actor=? AND created_at>=datetime(?,'unixepoch')"),
            params![self.scope.as_str(), self.actor, now - window],
            |row| row.get(0),
        )?;
        if count >= self.max_events {
            return Err(LimitExceeded.into());
        }
        Ok(())
    }
}

fn record_at(conn: &Connection, scope: Scope, actor: &str, now: i64) -> anyhow::Result<()> {
    let history = history_for(actor);
    let inserted = conn.execute(
        &format!(
            "INSERT INTO {history}(scope,actor,created_at) VALUES(?,?,datetime(?,'unixepoch'))"
        ),
        params![scope.as_str(), actor, now],
    )?;
    if inserted != 1 {
        return Err(CheckFailure::Unavailable.into());
    }
    Ok(())
}

/// Records an event in the same transaction as the content it admits.
pub(crate) fn check_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    limit: &Limit,
) -> anyhow::Result<()> {
    admit_at(tx, limit, Utc::now().timestamp()).map_err(check_error)
}

fn admit_at(tx: &Transaction<'_>, limit: &Limit, now: i64) -> anyhow::Result<()> {
    limit.check_at(tx, now)?;
    record_at(tx, limit.scope, &limit.actor, now)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Post,
    Reply,
    Repost,
    FailedLogin,
    PasswordReset,
    Registration,
    AnonymousPost,
    UpdateCheck,
}

impl Scope {
    const ALL: [Self; 8] = [
        Self::Post,
        Self::Reply,
        Self::Repost,
        Self::FailedLogin,
        Self::PasswordReset,
        Self::Registration,
        Self::AnonymousPost,
        Self::UpdateCheck,
    ];

    #[must_use]
    pub const fn window_secs(self) -> i64 {
        match self {
            Self::Post | Self::Reply | Self::Repost => 60,
            Self::FailedLogin | Self::PasswordReset | Self::UpdateCheck => 15 * 60,
            Self::Registration => 24 * 60 * 60,
            Self::AnonymousPost => 60 * 60,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Post => "post",
            Self::Reply => "reply",
            Self::Repost => "repost",
            Self::FailedLogin => "failed_login",
            Self::PasswordReset => "password_reset",
            Self::Registration => "registration",
            Self::AnonymousPost => "anonymous_post",
            Self::UpdateCheck => "update_check",
        }
    }
}

/// Atomically checks the limit and records the event. The supplied window
/// must match [`Scope::window_secs`].
///
/// The check and the insert happen inside one database transaction so that
/// concurrent requests from the same actor cannot all observe an under-limit
/// state and slip past the limit together.
///
/// # Errors
/// Returns an error if the limit has been reached or the check and event write cannot
/// complete.
pub async fn check_and_record(
    pool: &SqlitePool,
    scope: Scope,
    actor: &str,
    max_events: i64,
    window_secs: i64,
) -> anyhow::Result<()> {
    Limit {
        scope,
        actor: actor.to_owned(),
        max_events,
        window_secs,
    }
    .check_and_record(pool)
    .await
}

/// Compatibility wrapper. The supplied window must match [`Scope::window_secs`].
///
/// # Errors
/// Returns an error if the limit has been reached or recent events cannot be counted.
pub async fn ensure_under_limit(
    pool: &SqlitePool,
    scope: Scope,
    actor: &str,
    max_events: i64,
    window_secs: i64,
) -> anyhow::Result<()> {
    Limit {
        scope,
        actor: actor.to_owned(),
        max_events,
        window_secs,
    }
    .preflight(pool)
    .await
    .map(|_| ())
}

/// # Errors
/// Returns an error if the rate-limit event cannot be persisted.
pub async fn record(pool: &SqlitePool, scope: Scope, actor: &str) -> anyhow::Result<()> {
    let actor = actor.to_owned();
    pool.call(move |conn| record_at(conn, scope, &actor, Utc::now().timestamp()))
        .await
        .map_err(check_error)
}

pub(crate) async fn prune_expired(pool: &SqlitePool) -> anyhow::Result<()> {
    prune_old(pool, 0).await
}

/// Prune each scope independently. Older callers may retain more history,
/// but even a short explicit retention cannot invalidate a live event.
///
/// # Errors
/// Returns an error if old rate-limit records cannot be deleted.
pub async fn prune_old(pool: &SqlitePool, oldest_window_secs: i64) -> anyhow::Result<()> {
    pool.call(move |conn| prune_at(conn, Utc::now().timestamp(), oldest_window_secs))
        .await
}

fn prune_at(conn: &mut Connection, now: i64, minimum_retention: i64) -> anyhow::Result<()> {
    let tx = conn.transaction()?;
    for scope in Scope::ALL {
        let retention = scope.window_secs().max(minimum_retention);
        // The exact cutoff still counts toward admission. Unknown scopes are
        // left alone because this version cannot establish their window.
        for history in [PERSISTENT_HISTORY, PRIVATE_HISTORY] {
            tx.execute(
                &format!(
                    "DELETE FROM {history} WHERE scope=? AND created_at < datetime(?,'unixepoch')"
                ),
                params![scope.as_str(), now.saturating_sub(retention)],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}
