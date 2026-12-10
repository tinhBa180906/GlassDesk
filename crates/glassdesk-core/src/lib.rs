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
    CURRENT_SCHEMA_VERSION, Database, PROFILE_EXPORT_SCHEMA_VERSION, ProfileExportSnapshot,
    export_profile_to_toml, import_profile_from_toml,
};
