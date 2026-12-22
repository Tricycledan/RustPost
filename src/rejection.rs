//! Reviewed public explanations for submissions the author can correct or retry.
//!
//! Domain code returns these through `anyhow`. The HTTP boundary recovers them
//! by type, so any other error stays private and is reported as internal.

#[derive(Debug, thiserror::Error)]
pub enum Rejection {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    TooLarge(String),
    /// A temporary limit. The same submission may succeed later.
    #[error("{0}")]
    Busy(&'static str),
}

impl Rejection {
    pub(crate) fn over_limit(subject: &str, limit: u64) -> Self {
        Self::TooLarge(format!(
            "{subject} is larger than the {} limit. Choose a smaller file.",
            crate::render::format_bytes(limit)
        ))
    }
}
