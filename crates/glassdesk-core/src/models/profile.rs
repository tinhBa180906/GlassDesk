//! Workspace profile and per-monitor grid layout domain models
//! (`WORKSPACE_PROFILE`, `MONITOR_LAYOUT`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;

/// Maximum allowed character length for a workspace profile name.
pub const MAX_PROFILE_NAME_LEN: usize = 64;

/// Named workspace preset owning monitor layouts and default Liquid Glass theme (`WORKSPACE_PROFILE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceProfile {
    /// Unique identifier for this workspace profile.
    pub profile_id: Uuid,
    /// User-visible profile name (1..=64 characters).
    pub name: String,
    /// Whether this profile is currently active.
    pub is_active: bool,
    /// Whether drag/resize modifications to the desktop layout are locked.
    pub is_layout_locked: bool,
    /// Foreign key to the default [`crate::models::GlassThemeConfig`].
    pub default_theme_id: Uuid,
    /// UTC timestamp when the profile was created.
    pub created_at: DateTime<Utc>,
    /// UTC timestamp when the profile was last modified.
    pub updated_at: DateTime<Utc>,
}

impl WorkspaceProfile {
    /// Validates all domain invariants for this workspace profile.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `name` is empty or exceeds [`MAX_PROFILE_NAME_LEN`].
    pub fn validate(&self) -> Result<(), DomainError> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_PROFILE_NAME_LEN {
            return Err(DomainError::Validation(format!(
                "profile name must be non-empty and at most {MAX_PROFILE_NAME_LEN} characters"
            )));
        }
        Ok(())
    }
}

/// Per-monitor unified grid configuration scoped to a [`WorkspaceProfile`] (`MONITOR_LAYOUT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorLayout {
    /// Unique identifier for this monitor layout.
    pub layout_id: Uuid,
    /// Owning [`WorkspaceProfile`] identifier.
    pub profile_id: Uuid,
    /// Stable Windows monitor device identifier (e.g., `\\.\DISPLAY1` or EDID device path).
    pub monitor_device_id: String,
    /// Number of grid columns (`>= 4`).
    pub grid_cols: u16,
    /// Number of grid rows (`>= 4`).
    pub grid_rows: u16,
    /// Square cell size in physical/DIP pixels (`48..=256`).
    pub cell_size_px: u16,
    /// Whether native Windows desktop icons (`SysListView32`) should be hidden on this monitor.
    pub hide_native_desktop_icons: bool,
}

impl MonitorLayout {
    /// Validates all ERD v2.1 domain invariants for this monitor layout.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `monitor_device_id` is empty or grid dimensions
    /// fall outside their permitted bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.monitor_device_id.trim().is_empty() {
            return Err(DomainError::Validation(
                "monitor_device_id must be non-empty".into(),
            ));
        }

        if self.grid_cols < 4 {
            return Err(DomainError::Validation(
                "grid_cols must be at least 4".into(),
            ));
        }

        if self.grid_rows < 4 {
            return Err(DomainError::Validation(
                "grid_rows must be at least 4".into(),
            ));
        }

        if !(48..=256).contains(&self.cell_size_px) {
            return Err(DomainError::Validation(
                "cell_size_px must be within 48..=256".into(),
            ));
        }

        Ok(())
    }
}
