//! SQLite WAL persistence repository and atomic TOML profile export/import.

pub mod backup;
pub mod db;
pub mod repo;
pub mod toml_export;

pub use backup::{
    BACKUP_SCHEMA_VERSION, MAX_BACKUP_FILE_BYTES, WorkspaceBackupFile,
    WorkspaceBackupRestoreReport, WorkspaceBackupSummary, build_workspace_backup,
    export_workspace_backup_to_file, import_workspace_backup_from_file,
    parse_and_validate_backup_file, validate_workspace_backup, write_atomic_json_file,
};
pub use db::{CURRENT_SCHEMA_VERSION, Database};
pub use toml_export::{
    PROFILE_EXPORT_SCHEMA_VERSION, ProfileExportSnapshot, export_profile_to_toml,
    import_profile_from_toml,
};
