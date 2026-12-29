use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("validation error: {0}")]
    Validation(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("result rejected: {0}")]
    ResultRejected(String),

    #[error("upstream envelope too large: {0}")]
    UpstreamTooLarge(String),
}

pub type CoreResult<T> = Result<T, CoreError>;
