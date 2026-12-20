//! Application failures and conversions. Startup errors use anyhow with context.

mod http;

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
    /// Post writes also return correctable validation errors. Only admission
    /// errors use the rate-limit response mapping.
    pub(crate) fn post_write(error: anyhow::Error) -> Self {
        if error.is::<crate::rate_limit::LimitExceeded>()
            || error.is::<crate::rate_limit::CheckFailure>()
        {
            error.into()
        } else {
            Self::BadRequest(error.to_string())
        }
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
