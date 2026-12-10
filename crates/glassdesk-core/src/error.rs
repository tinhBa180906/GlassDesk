//! Domain-level error definitions shared across all GlassDesk crates.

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
