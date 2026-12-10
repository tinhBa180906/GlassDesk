#![forbid(unsafe_code)]

//! Core domain types, ERD v2.1 models, SQLite WAL repository, atomic TOML persistence,
//! error definitions, and path resolution for GlassDesk.
//!
//! Planned modules for subsequent work packages:
//! - `grid` (WP-0.3): Unified desktop grid layout math inside `rcWork`.
//! - `state` (WP-0.3): Unidirectional `AppCommand` / `AppEffect` state machine.

pub mod error;
pub mod models;
pub mod paths;
pub mod storage;

pub use error::DomainError;
pub use paths::{AppMode, AppPaths, PORTABLE_FLAG_FILE};
pub use storage::{
    CURRENT_SCHEMA_VERSION, Database, PROFILE_EXPORT_SCHEMA_VERSION, ProfileExportSnapshot,
    export_profile_to_toml, import_profile_from_toml,
};
