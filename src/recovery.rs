//! Optional 12-word recovery phrases, the only self-service password reset.
//!
//! A phrase is as sensitive as a password. It exists in plain text only in the
//! response that issues it and in the reset form its owner submits. The
//! database keeps an Argon2id verifier, and each phrase works at most once.

use anyhow::Context as _;
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use std::sync::LazyLock;

use crate::auth;
use crate::db::SqlitePool;

#[cfg(test)]
mod tests;

/// The English list published with BIP-39: 2048 sorted lowercase words that
/// differ within their first four letters. `RustPost` phrases are independent
/// random words without a wallet checksum, and are never derived from a seed.
const WORDS: &str = include_str!("recovery/words.txt");
static WORD_LIST: LazyLock<Vec<&'static str>> = LazyLock::new(|| WORDS.lines().collect());

const PHRASE_WORDS: usize = 12;
/// An issued phrase needs at most 107 bytes. The rest allows for line breaks.
pub(crate) const MAX_INPUT_BYTES: usize = 1024;

/// Checked when no usable account matches, so that an unknown name costs the
/// same Argon2 work as an enrolled one. The parameters must stay equal to
/// those of [`auth::hash_password`]. No phrase is known to match it.
const ABSENT_VERIFIER: &str = "$argon2id$v=19$m=19456,t=2,p=1$UnVzdFBvc3RBYnNlbnRWMQ$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// A well-formed phrase in canonical form. It deliberately has no `Debug` or
/// `Display`, so it cannot reach a log through ordinary formatting.
pub(crate) struct Phrase(String);

impl Phrase {
    /// Draws 12 of 2048 words independently: 132 bits of entropy.
    fn generate() -> anyhow::Result<Self> {
        let mut random = [0_u8; PHRASE_WORDS * 2];
        getrandom::fill(&mut random).context("generate recovery phrase")?;
        let mut words = Vec::with_capacity(PHRASE_WORDS);
        for pair in random.as_chunks::<2>().0 {
            // The list length is a power of two, so the low bits are uniform.
            let index = usize::from(u16::from_le_bytes(*pair) & 0x07ff);
            words.push(*WORD_LIST.get(index).context("recovery word list")?);
        }
        Ok(Self(words.join(" ")))
    }

    /// Accepts surrounding or repeated whitespace, line breaks, capitals and
    /// the byte order mark some editors add. Everything else is malformed.
    pub(crate) fn parse(input: &str) -> Option<Self> {
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        if input.len() > MAX_INPUT_BYTES {
            return None;
        }
        let words = input
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        let known = |word: &String| WORD_LIST.binary_search(&word.as_str()).is_ok();
        (words.len() == PHRASE_WORDS && words.iter().all(known)).then(|| Self(words.join(" ")))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// The word list for the reset page, which checks a chosen file in the browser.
pub(crate) const fn word_list() -> &'static str {
    WORDS
}

/// The enrolled phrase, without anything that could verify a guess.
pub(crate) struct Enrollment {
    /// Identifies one issued phrase, so a stale form cannot replace a newer one.
    pub issue_id: String,
    pub created_at: String,
}

pub(crate) async fn enrollment(
    pool: &SqlitePool,
    user_id: i64,
) -> anyhow::Result<Option<Enrollment>> {
    pool.call(move |conn| {
        Ok(conn
            .query_row(
                "SELECT issue_id, created_at FROM recovery_phrases WHERE user_id = ?",
                [user_id],
                |row| {
                    Ok(Enrollment {
                        issue_id: row.get(0)?,
                        created_at: row.get(1)?,
                    })
                },
            )
            .optional()?)
    })
    .await
}

pub(crate) enum Issue {
    Issued(Phrase),
    WrongPassword,
    /// Another submission changed the phrase after this form was opened.
    Stale,
}

/// Whether a settings form still describes the account: the phrase it was
/// rendered for is the current one, and so is the password it was confirmed with.
fn form_is_current(
    conn: &Connection,
    user_id: i64,
    issue_id: &str,
    password_hash: &str,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT COALESCE((SELECT issue_id FROM recovery_phrases WHERE user_id = ?1), '') = ?2
            AND EXISTS(SELECT 1 FROM users WHERE id = ?1 AND password_hash = ?3 AND is_deleted = 0 AND is_suspended = 0)",
        params![user_id, issue_id, password_hash],
        |row| row.get(0),
    )
}

/// Enables or replaces an account's phrase. `replaces` is the enrollment the
/// form was rendered for, or empty when there was none. Without that check, two
/// overlapping submissions could store one phrase and show the other.
pub(crate) async fn issue(
    pool: &SqlitePool,
    user_id: i64,
    current_password: &str,
    replaces: &str,
) -> anyhow::Result<Issue> {
    let Some(password_hash) = auth::verified_password_hash(pool, user_id, current_password).await?
    else {
        return Ok(Issue::WrongPassword);
    };
    let phrase = Phrase::generate()?;
    let verifier = auth::hash_password_async(phrase.as_str().to_owned()).await?;
    let issue_id = uuid::Uuid::new_v4().to_string();
    let replaces = replaces.to_owned();
    let stored = pool
        .call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !form_is_current(&tx, user_id, &replaces, &password_hash)? {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO recovery_phrases(user_id, issue_id, verifier) VALUES(?, ?, ?)
                 ON CONFLICT(user_id) DO UPDATE SET issue_id = excluded.issue_id,
                     verifier = excluded.verifier, created_at = excluded.created_at",
                params![user_id, issue_id, verifier],
            )?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    Ok(if stored {
        Issue::Issued(phrase)
    } else {
        Issue::Stale
    })
}

pub(crate) enum Disable {
    Disabled,
    WrongPassword,
    /// The phrase or password changed after this form was opened.
    Stale,
}

/// Turns off the phrase the form was rendered for. An older form must not turn
/// off a phrase that was created since.
pub(crate) async fn disable(
    pool: &SqlitePool,
    user_id: i64,
    current_password: &str,
    issue_id: &str,
) -> anyhow::Result<Disable> {
    let Some(password_hash) = auth::verified_password_hash(pool, user_id, current_password).await?
    else {
        return Ok(Disable::WrongPassword);
    };
    let issue_id = issue_id.to_owned();
    pool.call(move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !form_is_current(&tx, user_id, &issue_id, &password_hash)? {
            return Ok(Disable::Stale);
        }
        tx.execute("DELETE FROM recovery_phrases WHERE user_id = ?", [user_id])?;
        tx.commit()?;
        Ok(Disable::Disabled)
    })
    .await
}

/// Proof that a submitted phrase matched one particular enrollment.
pub(crate) struct Verified {
    user_id: i64,
    issue_id: String,
}

/// Checks a phrase for an account that may log in. Every other outcome is the
/// same `None` after the same single lookup and Argon2 check, whether the
/// account is unknown, never enrolled, suspended, deleted or simply different.
pub(crate) async fn verify(
    pool: &SqlitePool,
    username: &str,
    phrase: &Phrase,
) -> anyhow::Result<Option<Verified>> {
    let normalized = username.trim().to_ascii_lowercase();
    let enrolled: Option<(i64, String, String)> = pool
        .call(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT u.id, r.issue_id, r.verifier
                     FROM users u JOIN recovery_phrases r ON r.user_id = u.id
                     WHERE u.normalized_username = ? AND u.is_suspended = 0 AND u.is_deleted = 0",
                    [normalized],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?)
        })
        .await?;
    let (account, verifier) = enrolled.map_or_else(
        || (None, ABSENT_VERIFIER.to_owned()),
        |(user_id, issue_id, verifier)| (Some(Verified { user_id, issue_id }), verifier),
    );
    let matched = auth::verify_password_async(phrase.as_str().to_owned(), verifier).await?;
    Ok(account.filter(|_| matched))
}

/// Uses up the verified phrase, stores the new password and revokes every
/// session in one transaction. Returns `false` without changing anything if
/// another reset, a replacement or a suspension got there first.
///
/// A password change required by an administrator stays required, and a
/// scheduled deletion stays scheduled. The caller validates the new password.
pub(crate) async fn reset_password(
    pool: &SqlitePool,
    verified: Verified,
    new_password: &str,
) -> anyhow::Result<bool> {
    let hash = auth::hash_password_async(new_password.to_owned()).await?;
    let Verified { user_id, issue_id } = verified;
    pool.call(move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let consumed = tx.execute(
            "DELETE FROM recovery_phrases WHERE user_id = ? AND issue_id = ?",
            params![user_id, issue_id],
        )?;
        let updated = tx.execute(
            "UPDATE users SET password_hash = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND is_suspended = 0 AND is_deleted = 0",
            params![hash, user_id],
        )?;
        if consumed != 1 || updated != 1 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE sessions SET revoked_at = CURRENT_TIMESTAMP WHERE user_id = ? AND revoked_at IS NULL",
            [user_id],
        )?;
        tx.commit()?;
        Ok(true)
    })
    .await
}
