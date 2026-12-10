//! Application group container and launchable shortcut domain models
//! (`APP_GROUP`, `APP_ITEM`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;

/// Maximum allowed character length for an app group title.
pub const MAX_GROUP_TITLE_LEN: usize = 64;

/// Visual presentation style for an [`AppGroup`] container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupDisplayStyle {
    /// Classic iOS-style folder tile displaying a mini preview grid that expands on click.
    ClassicFolder,
    /// App Library style tile showing top 3 large icons plus a 2x2 overflow quadrant.
    AppLibraryTile,
}

impl GroupDisplayStyle {
    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::ClassicFolder => "ClassicFolder",
            Self::AppLibraryTile => "AppLibraryTile",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized display style.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "ClassicFolder" => Ok(Self::ClassicFolder),
            "AppLibraryTile" => Ok(Self::AppLibraryTile),
            other => Err(DomainError::Validation(format!(
                "invalid GroupDisplayStyle: {other}"
            ))),
        }
    }
}

/// Number of application icons displayed per page inside an expanded [`AppGroup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemsPerPage {
    /// 3x3 icon grid (9 items per page).
    Nine,
    /// 4x4 icon grid (16 items per page).
    Sixteen,
}

impl ItemsPerPage {
    /// Returns the numeric item capacity (`9` or `16`).
    #[must_use]
    pub const fn count(self) -> u8 {
        match self {
            Self::Nine => 9,
            Self::Sixteen => 16,
        }
    }
}

impl TryFrom<u8> for ItemsPerPage {
    type Error = DomainError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            9 => Ok(Self::Nine),
            16 => Ok(Self::Sixteen),
            other => Err(DomainError::Validation(format!(
                "items_per_page must be 9 or 16, got {other}"
            ))),
        }
    }
}

impl TryFrom<i64> for ItemsPerPage {
    type Error = DomainError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        match value {
            9 => Ok(Self::Nine),
            16 => Ok(Self::Sixteen),
            other => Err(DomainError::Validation(format!(
                "items_per_page must be 9 or 16, got {other}"
            ))),
        }
    }
}

/// iPhone-style application group container positioned on a [`crate::models::MonitorLayout`] (`APP_GROUP`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppGroup {
    /// Unique identifier for this application group.
    pub group_id: Uuid,
    /// Owning [`crate::models::MonitorLayout`] identifier.
    pub layout_id: Uuid,
    /// Optional per-group Liquid Glass theme override.
    pub theme_override_id: Option<Uuid>,
    /// User-visible group title (1..=64 characters).
    pub title: String,
    /// Visual style of the group tile.
    pub display_style: GroupDisplayStyle,
    /// Zero-based grid column origin.
    pub grid_col: u16,
    /// Zero-based grid row origin.
    pub grid_row: u16,
    /// Width in grid columns (`>= 1`).
    pub col_span: u16,
    /// Height in grid rows (`>= 1`).
    pub row_span: u16,
    /// Expanded folder grid density (`9` or `16` items per page).
    pub items_per_page: ItemsPerPage,
    /// Whether to render the group title label beneath the tile.
    pub show_label: bool,
    /// Whether to automatically collapse the expanded folder after launching an item.
    pub auto_collapse_on_launch: bool,
    /// Whether to automatically order grouped items by launch frequency.
    pub auto_sort_by_usage: bool,
}

impl AppGroup {
    /// Validates all ERD v2.1 domain invariants for this application group.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `title` is empty/too long or spans are zero.
    pub fn validate(&self) -> Result<(), DomainError> {
        let trimmed = self.title.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_GROUP_TITLE_LEN {
            return Err(DomainError::Validation(format!(
                "group title must be non-empty and at most {MAX_GROUP_TITLE_LEN} characters"
            )));
        }

        if self.col_span == 0 || self.row_span == 0 {
            return Err(DomainError::Validation(
                "group col_span and row_span must be at least 1".into(),
            ));
        }

        Ok(())
    }
}

/// Launch target classification for an [`AppItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppTargetType {
    /// Direct Win32 executable (`.exe`).
    Exe,
    /// Windows Shell shortcut (`.lnk`).
    Lnk,
    /// Web or protocol URL (`.url`, `https://`, etc.).
    Url,
    /// Filesystem directory opened in Explorer.
    Folder,
    /// Packaged UWP/MSIX Store application identified by AUMID.
    StoreAppAumid,
}

impl AppTargetType {
    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Exe => "Exe",
            Self::Lnk => "Lnk",
            Self::Url => "Url",
            Self::Folder => "Folder",
            Self::StoreAppAumid => "StoreAppAumid",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized target type.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "Exe" => Ok(Self::Exe),
            "Lnk" => Ok(Self::Lnk),
            "Url" => Ok(Self::Url),
            "Folder" => Ok(Self::Folder),
            "StoreAppAumid" => Ok(Self::StoreAppAumid),
            other => Err(DomainError::Validation(format!(
                "invalid AppTargetType: {other}"
            ))),
        }
    }
}

/// Launchable application shortcut placed either standalone on a monitor grid or inside an [`AppGroup`] (`APP_ITEM`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppItem {
    /// Unique identifier for this application item.
    pub item_id: Uuid,
    /// Owning [`crate::models::MonitorLayout`] identifier.
    pub layout_id: Uuid,
    /// Optional owning [`AppGroup`] identifier (`None` means standalone on the desktop grid).
    pub group_id: Option<Uuid>,
    /// User-visible shortcut label (non-empty).
    pub label: String,
    /// Classification of the launch target.
    pub target_type: AppTargetType,
    /// Executable/shortcut path, URL, folder path, or Store App AUMID (non-empty).
    pub target_path_or_aumid: String,
    /// Optional command-line arguments passed when launching.
    pub launch_arguments: Option<String>,
    /// Auto-extracted 256px PNG cache path (safe to regenerate on cache purge).
    pub icon_cache_path: Option<String>,
    /// User-selected custom icon path (preserved across cache purges).
    pub custom_icon_path: Option<String>,
    /// Standalone grid column (required when `group_id` is `None`).
    pub grid_col: Option<u16>,
    /// Standalone grid row (required when `group_id` is `None`).
    pub grid_row: Option<u16>,
    /// Deterministic ordering index within a group.
    pub sort_order: u32,
    /// Cumulative number of times this item has been launched.
    pub launch_count: u64,
    /// UTC timestamp of the most recent launch, if ever launched.
    pub last_launched_at: Option<DateTime<Utc>>,
}

impl AppItem {
    /// Validates all ERD v2.1 domain invariants for this application item.
    ///
    /// Enforces that standalone items (`group_id.is_none()`) MUST specify both
    /// `grid_col` and `grid_row`.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `label` or `target_path_or_aumid` is empty,
    /// or if a standalone item is missing grid coordinates.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.label.trim().is_empty() {
            return Err(DomainError::Validation(
                "app item label must be non-empty".into(),
            ));
        }

        if self.target_path_or_aumid.trim().is_empty() {
            return Err(DomainError::Validation(
                "target_path_or_aumid must be non-empty".into(),
            ));
        }

        if self.group_id.is_none() && (self.grid_col.is_none() || self.grid_row.is_none()) {
            return Err(DomainError::Validation(
                "standalone app item (group_id = None) must specify both grid_col and grid_row"
                    .into(),
            ));
        }

        Ok(())
    }
}
