use std::fmt::Write as _;

use anyhow::Context as _;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use axum::http::HeaderMap;
use chrono::{Duration, Utc};
use rusqlite::{OptionalExtension as _, params};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::config::Settings;
use crate::db::SqlitePool;
use crate::validation::{
    FIRST_ADMIN_USERNAME, normalize_admin_username, normalize_username, validate_password,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

impl From<&str> for Theme {
    fn from(value: &str) -> Self {
        match value {
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }
}

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent session and account flags coexist in the database."
)]
pub struct CurrentUser {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub is_suspended: bool,
    pub theme: Theme,
    pub nsfw_blur_enabled: bool,
    /// Set by an administrator; the account is limited to the password-change
    /// and logout flows until the password is changed.
    pub must_change_password: bool,
    /// Deadline for permanent account deletion, when a deletion is pending.
    pub deletion_scheduled_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub token: String,
    pub csrf_token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFailure {
    NoAccount,
    InvalidPassword,
    UnavailableAccount,
}

pub const USERNAME_TAKEN_MESSAGE: &str = "username is already taken";

/// `SQLite` extended result code for a `UNIQUE` constraint failure.
const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;

const fn is_unique_violation(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _) if code.extended_code == SQLITE_CONSTRAINT_UNIQUE
    )
}

/// # Errors
/// Returns an error for invalid account details, a taken username or failure to hash or store
/// the password.
pub async fn register_user(
    pool: &SqlitePool,
    settings: &Settings,
    username: &str,
    password: &str,
    is_admin: bool,
) -> anyhow::Result<i64> {
    let normalize = if is_admin {
        normalize_admin_username
    } else {
        normalize_username
    };
    let normalized = normalize(username, settings.accounts.max_username_len)?;
    validate_password(password, settings)?;
    let hash = hash_password_async(password.to_owned()).await?;
    let username = username.trim().to_owned();
    pool.call(move |conn| {
        let tx = conn.transaction()?;
        let current_taken = tx
            .query_row(
                "SELECT 1 FROM users WHERE normalized_username = ?",
                [&normalized],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        let historical_taken = tx
            .query_row(
                "SELECT 1 FROM username_history WHERE normalized_username = ?",
                [&normalized],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if current_taken || historical_taken {
            anyhow::bail!(USERNAME_TAKEN_MESSAGE);
        }
        // Administrator validation accepts this name, so the first-administrator rule is
        // enforced here. The transaction covers one created while setup was prompting.
        if normalized == FIRST_ADMIN_USERNAME && crate::admin::count_admins(&tx)? > 0 {
            anyhow::bail!("username is reserved for the first administrator");
        }
        let inserted = tx.execute(
            "INSERT INTO users (username, normalized_username, password_hash, display_name, is_admin) VALUES (?, ?, ?, ?, ?)",
            params![username, normalized, hash, username, i64::from(is_admin)],
        );
        let user_id = match inserted {
            Ok(_) => tx.last_insert_rowid(),
            Err(error) if is_unique_violation(&error) => {
                anyhow::bail!(USERNAME_TAKEN_MESSAGE);
            }
            Err(error) => return Err(error.into()),
        };
        tx.commit()?;
        Ok(user_id)
    })
    .await
}

/// # Errors
/// The outer result reports lookup, hashing and session failures. The inner result reports a
/// rejected login.
pub async fn login(
    pool: &SqlitePool,
    username: &str,
    password: &str,
) -> anyhow::Result<Result<Session, LoginFailure>> {
    let normalized = username.trim().to_ascii_lowercase();
    let row = pool
        .call(move |conn| {
            conn.query_row(
                "SELECT id, password_hash, is_suspended, is_deleted FROM users WHERE normalized_username = ?",
                [normalized],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(Into::into)
        })
        .await?;
    let Some(row) = row else {
        return Ok(Err(LoginFailure::NoAccount));
    };
    if row.2 != 0 || row.3 != 0 {
        return Ok(Err(LoginFailure::UnavailableAccount));
    }
    if !verify_password_async(password.to_owned(), row.1.clone()).await? {
        return Ok(Err(LoginFailure::InvalidPassword));
    }
    Ok(create_verified_session(pool, row.0, row.1)
        .await?
        .ok_or(LoginFailure::InvalidPassword))
}

/// # Errors
/// Returns an error if the new session cannot be stored.
pub async fn create_session(pool: &SqlitePool, user_id: i64) -> anyhow::Result<Session> {
    insert_session(pool, user_id, None)
        .await?
        .context("session was not created")
}

/// Creates a session only while the verified password is still the current one.
/// Otherwise a login that overlaps a password reset could outlive the reset's
/// revocation of every session.
async fn create_verified_session(
    pool: &SqlitePool,
    user_id: i64,
    verified_hash: String,
) -> anyhow::Result<Option<Session>> {
    insert_session(pool, user_id, Some(verified_hash)).await
}

async fn insert_session(
    pool: &SqlitePool,
    user_id: i64,
    verified_hash: Option<String>,
) -> anyhow::Result<Option<Session>> {
    let token = secure_token();
    let csrf_token = session_csrf_token(&token);
    let expires_at = Utc::now() + Duration::days(30);
    let token_hash = hash_token(&token);
    let csrf_hash = hash_token(&csrf_token);
    let expires_at = expires_at.to_rfc3339();
    let inserted = pool
        .call(move |conn| {
            Ok(conn.execute(
                "INSERT INTO sessions (user_id, token_hash, csrf_token_hash, expires_at)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE ?5 IS NULL OR EXISTS(SELECT 1 FROM users WHERE id = ?1 AND password_hash = ?5)",
                params![user_id, token_hash, csrf_hash, expires_at, verified_hash],
            )?)
        })
        .await?;
    Ok((inserted == 1).then_some(Session { token, csrf_token }))
}

/// Deletes sessions that expired or were revoked more than `grace_days` ago.
///
/// # Errors
/// Returns an error if the database cannot delete stale sessions.
pub async fn prune_stale_sessions(pool: &SqlitePool, grace_days: i64) -> anyhow::Result<usize> {
    let modifier = format!("-{grace_days} days");
    pool.call(move |conn| {
        let changed = conn.execute(
            r"
            DELETE FROM sessions
            WHERE (revoked_at IS NOT NULL AND datetime(revoked_at) < datetime('now', ?1))
               OR datetime(expires_at) < datetime('now', ?1)
            ",
            [modifier],
        )?;
        Ok(changed)
    })
    .await
}

/// # Errors
/// Returns an error if the session cannot be revoked in the database.
pub async fn revoke_session(pool: &SqlitePool, token: &str) -> anyhow::Result<()> {
    let token_hash = hash_token(token);
    pool.call(move |conn| {
        conn.execute(
            "UPDATE sessions SET revoked_at = CURRENT_TIMESTAMP WHERE token_hash = ?",
            [token_hash],
        )?;
        Ok(())
    })
    .await
}

/// # Errors
/// Returns an error if the password record cannot be read or checked.
pub async fn verify_user_password(
    pool: &SqlitePool,
    user_id: i64,
    password: &str,
) -> anyhow::Result<bool> {
    Ok(verified_password_hash(pool, user_id, password)
        .await?
        .is_some())
}

/// Returns the stored hash the password matched, so a later transaction can
/// check that the password has not changed since.
pub(crate) async fn verified_password_hash(
    pool: &SqlitePool,
    user_id: i64,
    password: &str,
) -> anyhow::Result<Option<String>> {
    let hash: Option<String> = pool
        .call(move |conn| {
            conn.query_row(
                "SELECT password_hash FROM users WHERE id = ? AND is_deleted = 0",
                [user_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
        })
        .await?;
    let Some(hash) = hash else {
        return Ok(None);
    };
    let matched = verify_password_async(password.to_owned(), hash.clone()).await?;
    Ok(matched.then_some(hash))
}

/// Argon2id hashing is intentionally CPU and memory heavy; run it on the
/// blocking pool so it cannot stall the async runtime under load.
#[derive(Debug, thiserror::Error)]
#[error("password processing is busy; try again shortly")]
pub(crate) struct PasswordWorkBusy;

static PASSWORD_WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Holds every hashing slot, so a test can see which requests need one.
#[cfg(test)]
pub(crate) async fn occupy_password_work() -> anyhow::Result<tokio::sync::SemaphorePermit<'static>>
{
    Ok(PASSWORD_WORK.acquire_many(2).await?)
}

/// # Errors
/// Returns an error if the hashing worker fails or cannot encode the password.
pub async fn hash_password_async(password: String) -> anyhow::Result<String> {
    let permit = tokio::time::timeout(std::time::Duration::from_secs(30), PASSWORD_WORK.acquire())
        .await
        .map_err(|_| PasswordWorkBusy)??;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hash_password(&password)
    })
    .await
    .context("password hashing task failed")?
}

pub(crate) async fn verify_password_async(
    password: String,
    encoded_hash: String,
) -> anyhow::Result<bool> {
    let permit = tokio::time::timeout(std::time::Duration::from_secs(30), PASSWORD_WORK.acquire())
        .await
        .map_err(|_| PasswordWorkBusy)??;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify_password(&password, &encoded_hash)
    })
    .await
    .context("password verification task failed")?
}

/// # Errors
/// Returns an error if the password checks fail or the account changes before the update
/// commits.
pub async fn change_password(
    pool: &SqlitePool,
    settings: &Settings,
    user_id: i64,
    current_password: &str,
    new_password: &str,
    confirm_new_password: &str,
    current_session_token: Option<&str>,
) -> anyhow::Result<()> {
    if new_password != confirm_new_password {
        anyhow::bail!("new passwords do not match");
    }
    validate_password(new_password, settings)?;
    let Some(verified_hash) = verified_password_hash(pool, user_id, current_password).await? else {
        anyhow::bail!("current password is incorrect");
    };
    let hash = hash_password_async(new_password.to_owned()).await?;
    let current_session_hash = current_session_token.map(hash_token);
    store_changed_password(pool, user_id, verified_hash, hash, current_session_hash).await
}

/// Replaces the password only while the one that was verified is still current.
/// Otherwise a change that overlaps a recovery reset could undo the reset and
/// lift an administrator's required change along with it.
async fn store_changed_password(
    pool: &SqlitePool,
    user_id: i64,
    verified_hash: String,
    hash: String,
    current_session_hash: Option<String>,
) -> anyhow::Result<()> {
    pool.call(move |conn| {
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE users SET password_hash = ?, must_change_password = 0, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND password_hash = ? AND is_deleted = 0",
            params![hash, user_id, verified_hash],
        )?;
        if updated == 0 {
            // The account was deleted or its password replaced after the
            // password was verified. Rolling back keeps the flag and every
            // session untouched instead of reporting a successful change that
            // never happened.
            anyhow::bail!("your password was changed by another request, so this change was not saved");
        }
        if let Some(current_session_hash) = current_session_hash {
            tx.execute(
                "UPDATE sessions SET revoked_at = CURRENT_TIMESTAMP WHERE user_id = ? AND token_hash != ? AND revoked_at IS NULL",
                params![user_id, current_session_hash],
            )?;
        } else {
            tx.execute(
                "UPDATE sessions SET revoked_at = CURRENT_TIMESTAMP WHERE user_id = ? AND revoked_at IS NULL",
                [user_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
    .await
}

/// # Errors
/// Returns an error if the session or account lookup fails.
pub async fn current_user(
    pool: &SqlitePool,
    headers: &HeaderMap,
) -> anyhow::Result<Option<CurrentUser>> {
    let Some(token) = session_cookie(headers) else {
        return Ok(None);
    };
    let token_hash = hash_token(&token);
    pool.call(move |conn| {
        conn.query_row(
            r"
        SELECT u.id, u.username, u.display_name, u.is_admin, u.is_suspended, u.theme,
               u.nsfw_blur_enabled, u.must_change_password, u.deletion_scheduled_at
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.token_hash = ? AND s.revoked_at IS NULL
          AND datetime(s.expires_at) > CURRENT_TIMESTAMP
          AND u.is_deleted = 0
        ",
            [token_hash],
            |row| {
                Ok(CurrentUser {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    display_name: row.get(2)?,
                    is_admin: row.get::<_, i64>(3)? != 0,
                    is_suspended: row.get::<_, i64>(4)? != 0,
                    theme: Theme::from(row.get::<_, String>(5)?.as_str()),
                    nsfw_blur_enabled: row.get::<_, i64>(6)? != 0,
                    must_change_password: row.get::<_, i64>(7)? != 0,
                    deletion_scheduled_at: row.get(8)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
}

/// # Errors
/// Returns an error if the session cookie cannot be resolved or its CSRF hashes cannot be
/// read.
pub async fn csrf_hashes_for_cookie(
    pool: &SqlitePool,
    token: &str,
) -> anyhow::Result<Option<Vec<String>>> {
    let token_hash = hash_token(token);
    pool.call(move |conn| {
        conn.query_row(
            "SELECT substr(s.csrf_token_hash, 1, 128), substr(s.previous_csrf_token_hash, 1, 4096) FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.revoked_at IS NULL AND datetime(s.expires_at) > CURRENT_TIMESTAMP AND u.is_deleted = 0",
            [token_hash],
            |row| {
                let current = row.get::<_, String>(0)?;
                let previous = row.get::<_, Option<String>>(1)?;
                let mut hashes = Vec::with_capacity(8);
                hashes.push(current);
                if let Some(previous) = previous {
                    hashes.extend(
                        previous
                            .lines()
                            .filter(|hash| !hash.is_empty())
                            .take(31)
                            .map(ToOwned::to_owned),
                    );
                }
                Ok(hashes)
            },
        )
        .optional()
        .map_err(Into::into)
    })
    .await
}

/// Parse all Cookie fields (including HTTP/2 split fields), rejecting duplicate
/// session names rather than letting browser/proxy ordering select an identity.
pub(crate) fn checked_session_cookie(headers: &HeaderMap) -> anyhow::Result<Option<String>> {
    let mut token = None;
    for raw in headers.get_all(axum::http::header::COOKIE) {
        let raw = raw.to_str().context("invalid Cookie header")?;
        for part in raw.split(';') {
            let Some((name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if name != "rustpost_session" {
                continue;
            }
            anyhow::ensure!(token.is_none(), "ambiguous session cookies");
            anyhow::ensure!(
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "invalid session cookie"
            );
            token = Some(value.to_owned());
        }
    }
    Ok(token)
}

#[must_use]
pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    checked_session_cookie(headers).ok().flatten()
}

/// A domain-separated token stable for one session. It cannot reveal the
/// `HttpOnly` session credential and survives page loads, tabs and restarts.
pub(crate) fn session_csrf_token(session: &str) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, session.as_bytes());
    let signature = ring::hmac::sign(&key, b"RustPost session CSRF v1");
    base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        signature.as_ref(),
    )
}

#[must_use]
pub fn set_session_cookie(session: &Session, secure: bool) -> String {
    cookie_value(
        "rustpost_session",
        &session.token,
        secure,
        Some(60 * 60 * 24 * 30),
    )
}

#[must_use]
pub fn clear_session_cookie(secure: bool) -> String {
    cookie_value("rustpost_session", "", secure, Some(0))
}

fn cookie_value(name: &str, value: &str, secure: bool, max_age: Option<u64>) -> String {
    let mut cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax");
    if secure {
        cookie.push_str("; Secure");
    }
    if let Some(max_age) = max_age {
        let _ = write!(cookie, "; Max-Age={max_age}");
    }
    cookie
}

/// # Errors
/// Returns an error if the password hasher cannot produce an encoded hash.
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let mut salt_bytes = [0_u8; 16];
    getrandom::fill(&mut salt_bytes).context("generate password salt")?;
    let params = Params::new(19_456, 2, 1, None)
        .map_err(|err| anyhow::anyhow!("invalid argon2 params: {err}"))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(password.as_bytes(), &salt_bytes)
        .map_err(|err| anyhow::anyhow!("password hashing failed: {err}"))?
        .to_string())
}

/// # Errors
/// Returns an error if the stored hash cannot be parsed.
pub fn verify_password(password: &str, encoded_hash: &str) -> anyhow::Result<bool> {
    let parsed = PasswordHash::new(encoded_hash)
        .map_err(|err| anyhow::anyhow!("invalid password hash: {err}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

#[must_use]
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, digest)
}

#[must_use]
pub fn secure_token() -> String {
    let mut token = Uuid::new_v4().simple().to_string();
    token.push_str(&Uuid::new_v4().simple().to_string());
    token
}

#[tokio::test]
async fn a_login_verified_before_a_password_change_gets_no_session() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let paths = crate::runtime::RuntimePaths::from_data_dir(directory.path().join("data"));
    paths.ensure()?;
    let pool = crate::db::connect(&paths.database_path).await?;
    crate::db::migrate(&pool).await?;
    let settings = Settings::default();
    let user = register_user(&pool, &settings, "overlap", "synthetic-password", false).await?;
    let verified = verified_password_hash(&pool, user, "synthetic-password")
        .await?
        .context("password did not match")?;
    assert!(
        create_verified_session(&pool, user, verified.clone())
            .await?
            .is_some()
    );
    // The reset commits between the login's password check and its session.
    pool.call(|conn| Ok(conn.execute("UPDATE users SET password_hash = 'changed'", [])?))
        .await?;
    assert!(
        create_verified_session(&pool, user, verified)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_password_change_cannot_overwrite_a_reset_that_finished_first() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let paths = crate::runtime::RuntimePaths::from_data_dir(directory.path().join("data"));
    paths.ensure()?;
    let pool = crate::db::connect(&paths.database_path).await?;
    crate::db::migrate(&pool).await?;
    let settings = Settings::default();
    let user = register_user(&pool, &settings, "overlap", "synthetic-password", false).await?;
    let verified = verified_password_hash(&pool, user, "synthetic-password")
        .await?
        .context("password did not match")?;
    // An administrator's requirement is in force and must survive as well.
    pool.call(|conn| {
        Ok(conn.execute(
            "UPDATE users SET password_hash = 'reset', must_change_password = 1",
            [],
        )?)
    })
    .await?;
    let stale = store_changed_password(&pool, user, verified, "stale".to_owned(), None).await;
    let stored: (String, bool) = pool
        .call(|conn| {
            Ok(conn.query_row(
                "SELECT password_hash, must_change_password FROM users",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .await?;
    assert_eq!(stored, ("reset".to_owned(), true));
    assert!(stale.is_err());
    store_changed_password(&pool, user, "reset".to_owned(), "next".to_owned(), None).await
}

#[cfg(test)]
#[tokio::test]
async fn only_the_first_administrator_may_take_the_admin_name() -> anyhow::Result<()> {
    const PASSWORD: &str = "synthetic-password";
    let directory = tempfile::tempdir()?;
    let paths = crate::runtime::RuntimePaths::from_data_dir(directory.path().join("data"));
    paths.ensure()?;
    let pool = crate::db::connect(&paths.database_path).await?;
    crate::db::migrate(&pool).await?;
    let settings = Settings::default();
    // An ordinary account never qualifies, even while there is no administrator.
    for name in ["admin", " Admin "] {
        assert!(
            register_user(&pool, &settings, name, PASSWORD, false)
                .await
                .is_err()
        );
    }
    assert!(
        register_user(&pool, &settings, "login", PASSWORD, true)
            .await
            .is_err()
    );
    // Setup saw no administrator and prompted, then another one was created first.
    assert_eq!(crate::admin::admin_count(&pool).await?, 0);
    register_user(&pool, &settings, "operator", PASSWORD, true).await?;
    let refused = register_user(&pool, &settings, "admin", PASSWORD, true)
        .await
        .err()
        .context("a later administrator took the name")?;
    assert!(refused.to_string().contains("first administrator"));
    assert_eq!(crate::admin::admin_count(&pool).await?, 1);
    pool.call(|conn| Ok(conn.execute("DELETE FROM users", [])?))
        .await?;
    register_user(&pool, &settings, "Admin", PASSWORD, true).await?;
    assert!(login(&pool, "admin", PASSWORD).await?.is_ok());
    assert!(
        register_user(&pool, &settings, "admin", PASSWORD, true)
            .await
            .is_err()
    );
    assert_eq!(crate::admin::admin_count(&pool).await?, 1);
    Ok(())
}
