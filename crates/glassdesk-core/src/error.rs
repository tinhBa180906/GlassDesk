//! Domain-level error definitions shared across all GlassDesk crates.

use rusqlite::ErrorCode;
use thiserror::Error;

/// Canonical error type for GlassDesk domain, configuration, storage, and platform operations.
#[derive(Debug, Error)]
pub enum DomainError {
    /// Underlying filesystem or OS I/O error.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    /// Configuration parsing, serialization, or missing setting error.
    #[error("configuration error: {0}")]
    Config(String),

    /// Persistence or database operation error.
    #[error("storage error: {0}")]
    Storage(String),

    /// Requested domain entity was not found in storage.
    #[error("not found: {0}")]
    NotFound(String),

    /// Relational or uniqueness constraint violation in storage.
    #[error("constraint violation: {0}")]
    ConstraintViolation(String),

    /// Input or invariant validation failure.
    #[error("validation error: {0}")]
    Validation(String),

    /// Windows OS or platform integration error.
    #[error("platform error: {0}")]
    Platform(String),

    /// Required application directory or environment path could not be resolved.
    #[error("invalid path: {0}")]
    InvalidPath(String),
}

impl From<rusqlite::Error> for DomainError {
    fn from(err: rusqlite::Error) -> Self {
        match err {
            rusqlite::Error::QueryReturnedNoRows => {
                Self::NotFound("requested record was not found".into())
            }
            rusqlite::Error::SqliteFailure(sqlite_err, msg)
                if sqlite_err.code == ErrorCode::ConstraintViolation =>
            {
                Self::ConstraintViolation(msg.unwrap_or_else(|| sqlite_err.to_string()))
            }
            other => Self::Storage(other.to_string()),
        }
    }
}

impl From<serde_json::Error> for DomainError {
    fn from(err: serde_json::Error) -> Self {
        Self::Config(format!("json error: {err}"))
    }
}

impl From<toml::ser::Error> for DomainError {
    fn from(err: toml::ser::Error) -> Self {
        Self::Config(format!("toml serialization error: {err}"))
    }
}

impl From<toml::de::Error> for DomainError {
    fn from(err: toml::de::Error) -> Self {
        Self::Config(format!("toml deserialization error: {err}"))
    }
}
