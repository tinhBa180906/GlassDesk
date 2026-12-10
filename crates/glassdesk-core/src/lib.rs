#![forbid(unsafe_code)]

//! Core domain types, error definitions, and path resolution for GlassDesk.
//!
//! Planned modules for subsequent work packages:
//! - `models` (WP-0.2): ERD v2.1 domain entities and canonical JSON settings.
//! - `grid` (WP-0.2): Unified desktop grid layout math inside `rcWork`.
//! - `state` (WP-0.2): Unidirectional `AppCommand` / `AppEffect` state machine.
//! - `storage` (WP-0.3): SQLite WAL repository and atomic TOML profile persistence.

pub mod error;
pub mod paths;

pub use error::DomainError;
pub use paths::{AppMode, AppPaths, PORTABLE_FLAG_FILE};
