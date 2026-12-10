//! Unidirectional `AppCommand` / `AppEffect` pure domain state machine for GlassDesk.

pub mod events;
pub mod store;

pub use events::{
    AppCommand, AppEffect, AppLibraryTilePreview, AppTarget, DroppedAppDescriptor, FocusMode,
    GroupModalView, SuspendReason, ThemeTarget,
};
pub use store::WorkspaceStateStore;
