//! SQLite WAL persistence repository and atomic TOML profile export/import.

pub mod db;
pub mod repo;
pub mod toml_export;

pub use db::{CURRENT_SCHEMA_VERSION, Database};
pub use toml_export::{
    PROFILE_EXPORT_SCHEMA_VERSION, ProfileExportSnapshot, export_profile_to_toml,
    import_profile_from_toml,
};
