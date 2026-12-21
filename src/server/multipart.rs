//! Shared bounded text reads for multipart forms.

use axum::extract::multipart::{Field, MultipartError};
use axum::http::StatusCode;

use crate::errors::{AppError, AppResult};

/// Parser diagnostics can describe the request or transport. Keep them private.
pub(super) fn read_error(error: &MultipartError) -> AppError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::PayloadTooLarge(
            "This submission is larger than the site allows. Use fewer or smaller files."
                .to_owned(),
        )
    } else {
        AppError::BadRequest("The form could not be read. Please submit it again.".to_owned())
    }
}

/// Bound multipart metadata independently from the much larger file-body cap.
pub(super) async fn read_form_text(mut field: Field<'_>) -> AppResult<String> {
    read_limited_text_field(&mut field, 64 * 1024).await
}

pub(super) fn field_size_after_chunk(read: u64, chunk_len: usize, limit: u64) -> Option<u64> {
    read.checked_add(u64::try_from(chunk_len).ok()?)
        .filter(|&total| total <= limit)
}

#[test]
fn field_size_rejects_overflow_even_at_the_largest_limit() {
    assert_eq!(field_size_after_chunk(2, 3, 5), Some(5));
    assert_eq!(field_size_after_chunk(2, 4, 5), None);
    assert_eq!(field_size_after_chunk(u64::MAX, 1, u64::MAX), None);
}

/// Reads a text multipart field with a byte cap so an oversized field cannot
/// force unbounded buffering.
pub(super) async fn read_limited_text_field(
    field: &mut Field<'_>,
    max_bytes: u64,
) -> AppResult<String> {
    let mut bytes = Vec::new();
    let mut read = 0;
    while let Some(chunk) = field.chunk().await.map_err(|err| read_error(&err))? {
        read = field_size_after_chunk(read, chunk.len(), max_bytes).ok_or_else(|| {
            AppError::BadRequest("a multipart form field is too large".to_owned())
        })?;
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_utf8| AppError::BadRequest("invalid form value".to_owned()))
}
