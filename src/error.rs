//! Application failures and conversions. Startup errors use anyhow with context.

mod http;

use crate::rejection::Rejection;
use crate::social::{DisabledAction, polls::PollInputError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerField {
    ScheduledAt,
    PollOptions,
    PollClosesAt,
}

impl ComposerField {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ScheduledAt => "scheduled_at",
            Self::PollOptions => "poll_options",
            Self::PollClosesAt => "poll_closes_at",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{1}")]
    InvalidComposerField(ComposerField, String),
    #[error("authentication required")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    #[error("{message}")]
    PostActionDisabled {
        message: &'static str,
        enhanced: bool,
    },
    #[error("form security token expired or changed")]
    Csrf,
    #[error("request origin could not be verified")]
    Origin,
    #[error("server is busy")]
    Busy,
    #[error("{0}")]
    PayloadTooLarge(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("not found")]
    NotFound,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Anyhow(anyhow::Error),
}

pub type Result<T> = std::result::Result<T, AppError>;
pub use Result as AppResult;

impl AppError {
    /// Classify a failed post, draft or attachment write by type. Only reviewed
    /// messages reach the author; anything unrecognized stays an internal error.
    pub(crate) fn composer(error: anyhow::Error) -> Self {
        if let Some(rejection) = error.downcast_ref::<Rejection>() {
            return match rejection {
                Rejection::Invalid(message) => Self::BadRequest((*message).to_owned()),
                Rejection::TooLarge(message) => Self::PayloadTooLarge(message.clone()),
                Rejection::Busy(_) => Self::Busy,
            };
        }
        if let Some(disabled) = error.downcast_ref::<DisabledAction>() {
            return Self::BadRequest(disabled.0.to_owned());
        }
        match error.downcast::<PollInputError>() {
            Ok(invalid) => invalid.into(),
            Err(error) => error.into(),
        }
    }
}

impl From<PollInputError> for AppError {
    fn from(error: PollInputError) -> Self {
        let field = match error {
            PollInputError::Choices(_) => ComposerField::PollOptions,
            PollInputError::CloseTime => ComposerField::PollClosesAt,
        };
        Self::InvalidComposerField(field, error.to_string())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(error: anyhow::Error) -> Self {
        use crate::rate_limit::{CheckFailure, LimitExceeded};
        if error.is::<LimitExceeded>() {
            Self::RateLimited(LimitExceeded.to_string())
        } else if error.is::<crate::auth::PasswordWorkBusy>()
            || matches!(
                error.downcast_ref::<CheckFailure>(),
                Some(CheckFailure::Unavailable)
            )
        {
            Self::Busy
        } else {
            Self::Anyhow(error)
        }
    }
}
