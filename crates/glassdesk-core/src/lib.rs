#![forbid(unsafe_code)]

//! Core domain types, ERD v2.1 models, unified `rcWork` grid solver, pure `AppCommand`/`AppEffect`
//! state machine, SQLite WAL repository, atomic TOML persistence, error definitions, and path
//! resolution for GlassDesk.

pub mod error;
pub mod grid;
pub mod models;
pub mod paths;
pub mod state;
pub mod storage;

pub use error::DomainError;
pub use grid::{
    GridEntityId, GridMetrics, GridPlacement, GridPos, GridRect, GridSolver, GridSpan, PointF32,
    RectF32, RectI32,
};
pub use paths::{AppMode, AppPaths, PORTABLE_FLAG_FILE};
pub use state::{
    AppCommand, AppEffect, AppLibraryTilePreview, AppTarget, DroppedAppDescriptor, FocusMode,
    GroupModalView, SuspendReason, ThemeTarget, WorkspaceStateStore,
};
pub use storage::{
    BACKUP_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, Database, MAX_BACKUP_FILE_BYTES,
    PROFILE_EXPORT_SCHEMA_VERSION, ProfileExportSnapshot, WorkspaceBackupFile,
    WorkspaceBackupRestoreReport, WorkspaceBackupSummary, build_workspace_backup,
    export_profile_to_toml, export_workspace_backup_to_file, import_profile_from_toml,
    import_workspace_backup_from_file, parse_and_validate_backup_file, validate_workspace_backup,
    write_atomic_json_file,
};
